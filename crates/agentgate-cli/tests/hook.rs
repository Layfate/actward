//! `agentgate hook` against recorded Claude Code PreToolUse payloads.

mod common;

use common::*;
use serde_json::{Value, json};
use std::io::Write;
use std::process::Stdio;

fn run_hook(sb: &Sandbox, input: Value) -> (i32, Option<Value>) {
    let mut child = sb
        .command(&["hook"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let json = if stdout.is_empty() {
        None
    } else {
        Some(serde_json::from_str(&stdout).expect("hook output must be JSON"))
    };
    (out.status.code().unwrap_or(-1), json)
}

fn pre_tool_use(sb: &Sandbox, tool: &str, input: Value) -> Value {
    json!({
        "session_id": "abc123",
        "transcript_path": "/tmp/t.jsonl",
        "cwd": sb.project().to_string_lossy(),
        "permission_mode": "default",
        "hook_event_name": "PreToolUse",
        "tool_name": tool,
        "tool_input": input,
        "tool_use_id": "toolu_01"
    })
}

const POLICY: &str = r#"
settings: { builtin_ask: claude }
rules:
  - id: no-ssh
    decision: deny
    reason: keys stay local
    match: { tool: Bash, args: { command: "*/.ssh/*" } }
  - id: confirm-push
    decision: ask
    match: { tool: Bash, args: { command: "*git push*" } }
  - id: reads-ok
    decision: allow
    match: { tool: Read }
"#;

#[test]
fn deny_produces_a_deny_decision() {
    let sb = Sandbox::new("hook-deny");
    sb.user_policy(POLICY);
    let (code, out) = run_hook(
        &sb,
        pre_tool_use(&sb, "Bash", json!({"command": "cat ~/.ssh/id_rsa"})),
    );
    assert_eq!(code, 0);
    let out = out.expect("deny must print a decision");
    assert_eq!(out["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
    let reason = out["hookSpecificOutput"]["permissionDecisionReason"]
        .as_str()
        .unwrap();
    assert!(
        reason.contains("no-ssh") && reason.contains("keys stay local"),
        "{reason}"
    );

    let calls = events(&sb.db(), "tool_call");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].source.as_deref(), Some("builtin"));
    assert_eq!(calls[0].tool.as_deref(), Some("Bash"));
}

#[test]
fn ask_defers_to_claude_by_default() {
    let sb = Sandbox::new("hook-ask");
    sb.user_policy(POLICY);
    let (_, out) = run_hook(
        &sb,
        pre_tool_use(&sb, "Bash", json!({"command": "git push origin main"})),
    );
    assert_eq!(
        out.unwrap()["hookSpecificOutput"]["permissionDecision"],
        "ask"
    );
}

#[test]
fn allow_never_skips_claude_prompts_unless_opted_in() {
    let sb = Sandbox::new("hook-allow");
    sb.user_policy(POLICY);
    let (code, out) = run_hook(
        &sb,
        pre_tool_use(&sb, "Read", json!({"file_path": "/repo/README.md"})),
    );
    assert_eq!(code, 0);
    assert!(
        out.is_none(),
        "an allow rule must leave Claude Code's own permissions in charge"
    );

    sb.user_policy(&POLICY.replace(
        "builtin_ask: claude",
        "builtin_ask: claude, builtin_allow_skips_prompt: true",
    ));
    let (_, out) = run_hook(
        &sb,
        pre_tool_use(&sb, "Read", json!({"file_path": "/repo/README.md"})),
    );
    assert_eq!(
        out.unwrap()["hookSpecificOutput"]["permissionDecision"],
        "allow"
    );
}

#[test]
fn mcp_tools_and_other_events_pass() {
    let sb = Sandbox::new("hook-mcp");
    sb.user_policy("settings: { default: deny }\n");
    let (_, out) = run_hook(
        &sb,
        pre_tool_use(&sb, "mcp__github__create_issue", json!({})),
    );
    assert!(
        out.is_none(),
        "MCP calls are gated by the proxy, not the hook"
    );
    let mut post = pre_tool_use(&sb, "Bash", json!({"command": "ls"}));
    post["hook_event_name"] = json!("PostToolUse");
    assert!(run_hook(&sb, post).1.is_none());
}

#[test]
fn dashboard_mode_falls_back_to_claude_prompt_without_daemon() {
    let sb = Sandbox::new("hook-dash");
    sb.user_policy(&POLICY.replace("builtin_ask: claude", "builtin_ask: dashboard"));
    let (_, out) = run_hook(
        &sb,
        pre_tool_use(&sb, "Bash", json!({"command": "git push"})),
    );
    let out = out.unwrap();
    assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "ask");
    assert!(
        out["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .contains("dashboard not running")
    );
}

#[test]
fn broken_policy_asks_instead_of_allowing() {
    let sb = Sandbox::new("hook-broken");
    sb.user_policy("rules: [ {id: x, decision: nope, match: {}} ]");
    let (code, out) = run_hook(&sb, pre_tool_use(&sb, "Bash", json!({"command": "ls"})));
    assert_eq!(code, 0);
    let out = out.unwrap();
    assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "ask");
    assert!(
        out["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .contains("policy error")
    );
}

#[test]
fn hook_is_fast() {
    let sb = Sandbox::new("hook-speed");
    sb.user_policy(POLICY);
    // Warm up (first run creates the database).
    run_hook(&sb, pre_tool_use(&sb, "Bash", json!({"command": "ls"})));
    let start = std::time::Instant::now();
    for _ in 0..5 {
        run_hook(&sb, pre_tool_use(&sb, "Bash", json!({"command": "ls"})));
    }
    let per_call = start.elapsed() / 5;
    eprintln!("hook round trip: {per_call:?}");
    // Generous bound for debug builds and loaded CI machines.
    assert!(
        per_call < std::time::Duration::from_millis(1500),
        "{per_call:?}"
    );
}
