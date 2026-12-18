//! `actward hook`: Claude Code hooks for built-in tools.
//!
//! As a `PreToolUse` hook, Claude Code runs this once per tool call, passes
//! the call as JSON on stdin, and reads a decision from stdout:
//!
//! ```json
//! {"hookSpecificOutput":{"hookEventName":"PreToolUse",
//!   "permissionDecision":"deny","permissionDecisionReason":"…"}}
//! ```
//!
//! Printing nothing leaves Claude Code's normal permission flow in charge.
//! Actward only ever *adds* restrictions: an `allow` from policy is not
//! turned into a prompt-skipping `allow` unless the user opts in.
//!
//! As a `PostToolUse` / `PostToolUseFailure` hook it records what the tool
//! returned (redacted) and prints nothing, so the result reaches the model
//! unchanged.
//!
//! MCP tools (`mcp__server__tool`) are skipped here: `actward run` gates
//! and records them at the protocol level, and doing both would ask twice
//! and log twice.

use crate::client::Client;
use actward_core::api::{ApprovalRequest, ApprovalStatus};
use actward_core::event::kind;
use actward_core::policy::{BuiltinAsk, Call, Evaluation, PolicySources};
use actward_core::redact::{redact_value, redacted};
use actward_core::{Decision, Source};
use actward_store::{NewEvent, NewSession, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::Read;
use std::path::PathBuf;

#[derive(Debug, Deserialize)]
pub struct HookInput {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub hook_event_name: Option<String>,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub tool_input: Value,
    #[serde(default)]
    pub tool_use_id: Option<String>,
    #[serde(default)]
    pub permission_mode: Option<String>,
    /// `PostToolUse`: what the tool returned. Its shape depends on the tool.
    #[serde(default)]
    pub tool_response: Option<Value>,
    /// `PostToolUseFailure`: what went wrong (a string today; kept as a
    /// `Value` so a schema change cannot make the hook reject its input).
    #[serde(default)]
    pub error: Option<Value>,
    /// `PostToolUseFailure`: the call was aborted rather than failing.
    #[serde(default)]
    pub is_interrupt: Option<bool>,
    /// `PostToolUse*`: how long the tool ran, measured by Claude Code.
    #[serde(default)]
    pub duration_ms: Option<i64>,
}

/// Hook events whose input carries a tool's outcome.
pub const RESULT_EVENTS: [&str; 2] = ["PostToolUse", "PostToolUseFailure"];

/// Longest string kept in a logged built-in tool result. Longer strings
/// (a whole file from `Read`, say) are cut after redaction, so the audit
/// log stays small without ever cutting a secret in half before masking it.
const MAX_LOGGED_STRING: usize = 32 * 1024;

/// What the hook prints.
#[derive(Debug, PartialEq)]
pub enum HookOutput {
    /// Print nothing: Claude Code's normal permission flow applies.
    Pass,
    Decide {
        decision: &'static str,
        reason: String,
    },
}

impl HookOutput {
    pub fn to_json(&self) -> Option<Value> {
        match self {
            HookOutput::Pass => None,
            HookOutput::Decide { decision, reason } => Some(json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": decision,
                    "permissionDecisionReason": reason,
                }
            })),
        }
    }
}

/// Entry point: read stdin, decide, print. Always exits 0 so Claude Code
/// applies the JSON decision (exit 1 would be ignored, exit 2 is reserved
/// for hard failures below).
pub fn main() -> i32 {
    let mut raw = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut raw) {
        eprintln!("actward hook: cannot read stdin: {e}");
        return 1;
    }
    let input: HookInput = match serde_json::from_str(&raw) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("actward hook: invalid hook input: {e}");
            return 1;
        }
    };
    let out = handle(&input);
    if let Some(v) = out.to_json() {
        println!("{v}");
    }
    0
}

/// Dispatch on the hook event: results are recorded, calls are decided.
pub fn handle(input: &HookInput) -> HookOutput {
    match input.hook_event_name.as_deref() {
        Some(e) if RESULT_EVENTS.contains(&e) => {
            record_result(input);
            HookOutput::Pass
        }
        _ => decide(input),
    }
}

/// The Claude Code session's audit-log session, opened lazily per hook run.
struct Recorder {
    store: Option<Store>,
    session_id: String,
}

impl Recorder {
    fn open(input: &HookInput, cwd: &std::path::Path) -> Self {
        let store = Store::open(&actward_core::paths::db_path()).ok();
        let session_id = format!(
            "claude-{}",
            input.session_id.as_deref().unwrap_or("unknown")
        );
        if let Some(s) = &store {
            let _ = s.insert_session(&NewSession {
                id: session_id.clone(),
                source: Source::Builtin.as_str().into(),
                server_name: None,
                agent: Some("claude-code".into()),
                agent_session_id: input.session_id.clone(),
                cwd: Some(cwd.to_string_lossy().into_owned()),
                command: None,
            });
        }
        Self { store, session_id }
    }

    fn log(&self, e: NewEvent) -> Option<i64> {
        let s = self.store.as_ref()?;
        s.insert_event(&NewEvent {
            session_id: self.session_id.clone(),
            source: Some("builtin".into()),
            ..e
        })
        .ok()
    }
}

fn input_cwd(input: &HookInput) -> PathBuf {
    input
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default()
}

/// A built-in tool for this hook to handle: not an MCP tool (the proxy has
/// those), and present at all.
fn builtin_tool(input: &HookInput) -> Option<&str> {
    input
        .tool_name
        .as_deref()
        .filter(|t| !t.starts_with("mcp__"))
}

/// Log a `PostToolUse` / `PostToolUseFailure` event as a `tool_result`.
fn record_result(input: &HookInput) {
    let Some(tool) = builtin_tool(input) else {
        return;
    };
    let failed = input.hook_event_name.as_deref() == Some("PostToolUseFailure");
    let mut payload = if failed {
        json!({ "error": input.error, "interrupted": input.is_interrupt.unwrap_or(false) })
    } else {
        json!({ "result": input.tool_response })
    };
    // Redact before cutting, so a long string never loses half a secret.
    let secrets = redact_value(&mut payload);
    let truncated = truncate_strings(&mut payload, MAX_LOGGED_STRING);
    if secrets > 0 {
        payload["redactions"] = json!(secrets);
    }
    if truncated > 0 {
        payload["truncated"] = json!(truncated);
    }
    Recorder::open(input, &input_cwd(input)).log(NewEvent {
        kind: kind::TOOL_RESULT.into(),
        request_id: input.tool_use_id.clone(),
        tool: Some(tool.to_owned()),
        duration_ms: input.duration_ms,
        is_error: failed,
        payload,
        ..Default::default()
    });
}

/// Cut every string longer than `max` bytes (at a character boundary) and
/// mark how much was dropped. Returns how many strings were cut.
fn truncate_strings(value: &mut Value, max: usize) -> usize {
    match value {
        Value::String(s) if s.len() > max => {
            let mut end = max;
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            let dropped = s.len() - end;
            s.truncate(end);
            s.push_str(&format!("…[truncated {dropped} bytes]"));
            1
        }
        Value::Array(items) => items.iter_mut().map(|v| truncate_strings(v, max)).sum(),
        Value::Object(map) => map.values_mut().map(|v| truncate_strings(v, max)).sum(),
        _ => 0,
    }
}

pub fn decide(input: &HookInput) -> HookOutput {
    if input
        .hook_event_name
        .as_deref()
        .is_some_and(|e| e != "PreToolUse")
    {
        return HookOutput::Pass;
    }
    let Some(tool) = builtin_tool(input) else {
        return HookOutput::Pass;
    };
    let cwd = input_cwd(input);
    let recorder = Recorder::open(input, &cwd);
    let session_id = recorder.session_id.clone();
    let log = |e: NewEvent| recorder.log(e);

    let policy = match PolicySources::for_cwd(&cwd).load() {
        Ok(p) => p,
        Err(e) => {
            log(NewEvent {
                kind: kind::ERROR.into(),
                is_error: true,
                payload: json!({ "error": e.to_string() }),
                ..Default::default()
            });
            // A broken policy should not silently allow everything, nor
            // block the user from working: fall back to Claude's own prompt.
            return HookOutput::Decide {
                decision: "ask",
                reason: format!("Actward policy error ({e}). Confirm this call manually."),
            };
        }
    };

    let args = if input.tool_input.is_null() {
        json!({})
    } else {
        input.tool_input.clone()
    };
    let eval = policy.evaluate(&Call {
        source: Source::Builtin,
        server: None,
        tool,
        args: &args,
    });
    let shown = redacted(&args);
    let event_id = log(NewEvent {
        kind: kind::TOOL_CALL.into(),
        request_id: input.tool_use_id.clone(),
        tool: Some(tool.to_owned()),
        decision: Some(eval.decision.as_str().into()),
        rule_ids: eval.rule_ids.clone(),
        payload: json!({
            "arguments": shown,
            "reason": eval.reason,
            "defaulted": eval.defaulted,
            "granted_by": eval.granted_by,
            "permission_mode": input.permission_mode,
        }),
        ..Default::default()
    });

    let rule = eval.deciding_rule().to_owned();
    match eval.decision {
        Decision::Deny => HookOutput::Decide {
            decision: "deny",
            reason: deny_reason(&eval, &rule),
        },
        Decision::Allow => {
            if let Some(g) = &eval.granted_by {
                HookOutput::Decide {
                    decision: "allow",
                    reason: format!("Previously approved in Actward ({g})"),
                }
            } else if policy.settings.builtin_allow_skips_prompt && !eval.defaulted {
                HookOutput::Decide {
                    decision: "allow",
                    reason: format!("Allowed by Actward rule {rule}"),
                }
            } else {
                HookOutput::Pass
            }
        }
        Decision::Ask => {
            let reason = format!(
                "Actward rule {rule} asks for confirmation{}",
                eval.reason
                    .as_deref()
                    .map(|r| format!(": {r}"))
                    .unwrap_or_default()
            );
            if policy.settings.builtin_ask == BuiltinAsk::Claude {
                return HookOutput::Decide {
                    decision: "ask",
                    reason,
                };
            }
            let req = ApprovalRequest {
                session_id: session_id.clone(),
                event_id,
                source: Source::Builtin,
                server: None,
                tool: tool.to_owned(),
                args: shown,
                rule_ids: eval.rule_ids.clone(),
                reason: eval.reason.clone(),
                cwd: Some(cwd.to_string_lossy().into_owned()),
                timeout_secs: policy.settings.ask_timeout_secs,
            };
            let outcome = dashboard_approval(&req, policy.settings.daemon_port);
            log(NewEvent {
                kind: kind::APPROVAL.into(),
                request_id: input.tool_use_id.clone(),
                tool: Some(tool.to_owned()),
                payload: json!({ "status": outcome.map(|s| s.as_str()).unwrap_or("unreachable"), "event_id": event_id }),
                ..Default::default()
            });
            match outcome {
                Some(ApprovalStatus::Approved) => HookOutput::Decide {
                    decision: "allow",
                    reason: "Approved in the Actward dashboard".into(),
                },
                Some(ApprovalStatus::Denied) => HookOutput::Decide {
                    decision: "deny",
                    reason: format!("Denied by the user in Actward (rule {rule})"),
                },
                Some(_) => HookOutput::Decide {
                    decision: "deny",
                    reason: format!("Not approved in Actward in time (rule {rule})"),
                },
                // Dashboard not running: let Claude Code ask instead.
                None => HookOutput::Decide {
                    decision: "ask",
                    reason: format!("{reason} (Actward dashboard not running)"),
                },
            }
        }
    }
}

fn deny_reason(eval: &Evaluation, rule: &str) -> String {
    format!(
        "Blocked by Actward policy (rule {rule}){}. If this is needed, ask the user to allow it.",
        eval.reason
            .as_deref()
            .map(|r| format!(": {r}"))
            .unwrap_or_default()
    )
}

fn dashboard_approval(req: &ApprovalRequest, port: u16) -> Option<ApprovalStatus> {
    let client = Client::discover(crate::daemon_port(port))?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    rt.block_on(client.request_approval(req))
        .ok()
        .map(|o| o.status)
}
