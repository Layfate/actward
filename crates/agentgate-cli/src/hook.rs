//! `agentgate hook`: a Claude Code `PreToolUse` hook for built-in tools.
//!
//! Claude Code runs this once per tool call, passes the call as JSON on
//! stdin, and reads a decision from stdout:
//!
//! ```json
//! {"hookSpecificOutput":{"hookEventName":"PreToolUse",
//!   "permissionDecision":"deny","permissionDecisionReason":"…"}}
//! ```
//!
//! Printing nothing leaves Claude Code's normal permission flow in charge.
//! AgentGate only ever *adds* restrictions: an `allow` from policy is not
//! turned into a prompt-skipping `allow` unless the user opts in.
//!
//! MCP tools (`mcp__server__tool`) are skipped here: `agentgate run` gates
//! them at the protocol level, and gating both would ask twice.

use crate::client::Client;
use agentgate_core::api::{ApprovalRequest, ApprovalStatus};
use agentgate_core::event::kind;
use agentgate_core::policy::{BuiltinAsk, Call, Evaluation, PolicySources};
use agentgate_core::redact::redacted;
use agentgate_core::{Decision, Source};
use agentgate_store::{NewEvent, NewSession, Store};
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
}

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
        eprintln!("agentgate hook: cannot read stdin: {e}");
        return 1;
    }
    let input: HookInput = match serde_json::from_str(&raw) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("agentgate hook: invalid hook input: {e}");
            return 1;
        }
    };
    let out = decide(&input);
    if let Some(v) = out.to_json() {
        println!("{v}");
    }
    0
}

pub fn decide(input: &HookInput) -> HookOutput {
    if input
        .hook_event_name
        .as_deref()
        .is_some_and(|e| e != "PreToolUse")
    {
        return HookOutput::Pass;
    }
    let Some(tool) = input.tool_name.as_deref() else {
        return HookOutput::Pass;
    };
    if tool.starts_with("mcp__") {
        return HookOutput::Pass;
    }
    let cwd = input
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();

    let store = Store::open(&agentgate_core::paths::db_path()).ok();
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
    let log = |e: NewEvent| -> Option<i64> {
        let s = store.as_ref()?;
        s.insert_event(&NewEvent {
            session_id: session_id.clone(),
            source: Some("builtin".into()),
            ..e
        })
        .ok()
    };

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
                reason: format!("AgentGate policy error ({e}). Confirm this call manually."),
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
                    reason: format!("Previously approved in AgentGate ({g})"),
                }
            } else if policy.settings.builtin_allow_skips_prompt && !eval.defaulted {
                HookOutput::Decide {
                    decision: "allow",
                    reason: format!("Allowed by AgentGate rule {rule}"),
                }
            } else {
                HookOutput::Pass
            }
        }
        Decision::Ask => {
            let reason = format!(
                "AgentGate rule {rule} asks for confirmation{}",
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
                    reason: "Approved in the AgentGate dashboard".into(),
                },
                Some(ApprovalStatus::Denied) => HookOutput::Decide {
                    decision: "deny",
                    reason: format!("Denied by the user in AgentGate (rule {rule})"),
                },
                Some(_) => HookOutput::Decide {
                    decision: "deny",
                    reason: format!("Not approved in AgentGate in time (rule {rule})"),
                },
                // Dashboard not running: let Claude Code ask instead.
                None => HookOutput::Decide {
                    decision: "ask",
                    reason: format!("{reason} (AgentGate dashboard not running)"),
                },
            }
        }
    }
}

fn deny_reason(eval: &Evaluation, rule: &str) -> String {
    format!(
        "Blocked by AgentGate policy (rule {rule}){}. If this is needed, ask the user to allow it.",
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
