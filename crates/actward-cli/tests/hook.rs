//! `actward hook` against recorded Claude Code PreToolUse payloads.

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

fn post_tool_use(sb: &Sandbox, event: &str, tool: &str, id: &str, extra: Value) -> Value {
    let mut v = pre_tool_use(sb, tool, json!({"command": "cat .env"}));
    v["hook_event_name"] = json!(event);
    v["tool_use_id"] = json!(id);
    for (k, val) in extra.as_object().unwrap() {
        v[k] = val.clone();
    }
    v
}

#[test]
fn results_are_logged_redacted_without_touching_the_output() {
    let sb = Sandbox::new("hook-post");
    sb.user_policy(POLICY);
    let token = "ghp_0123456789abcdefghijklmnopqrstuvwxyzAB";

    let (code, out) = run_hook(
        &sb,
        post_tool_use(
            &sb,
            "PostToolUse",
            "Bash",
            "toolu_ok",
            json!({
                "tool_response": {"stdout": format!("GITHUB_TOKEN={token}\n"), "stderr": "", "interrupted": false},
                "duration_ms": 42
            }),
        ),
    );
    assert_eq!(code, 0);
    assert!(
        out.is_none(),
        "a result hook must never change what the model sees"
    );

    let (code, out) = run_hook(
        &sb,
        post_tool_use(
            &sb,
            "PostToolUseFailure",
            "Bash",
            "toolu_fail",
            json!({"error": "Exit code 1\nError: Cannot find module 'express'", "is_interrupt": false, "duration_ms": 7}),
        ),
    );
    assert_eq!(code, 0);
    assert!(out.is_none());

    // MCP results are the proxy's job.
    run_hook(
        &sb,
        post_tool_use(
            &sb,
            "PostToolUse",
            "mcp__github__get_me",
            "toolu_mcp",
            json!({"tool_response": [{"type": "text", "text": "hi"}]}),
        ),
    );

    let results = events(&sb.db(), "tool_result");
    assert_eq!(results.len(), 2, "{results:?}");

    let ok = &results[0];
    assert_eq!(ok.source.as_deref(), Some("builtin"));
    assert_eq!(ok.tool.as_deref(), Some("Bash"));
    assert_eq!(ok.request_id.as_deref(), Some("toolu_ok"));
    assert_eq!(ok.duration_ms, Some(42));
    assert!(!ok.is_error);
    let text = ok.payload.to_string();
    assert!(
        !text.contains(token),
        "secret reached the audit log: {text}"
    );
    assert!(text.contains("[REDACTED:github-token:"), "{text}");
    assert_eq!(ok.payload["redactions"], json!(1));

    let failed = &results[1];
    assert_eq!(failed.request_id.as_deref(), Some("toolu_fail"));
    assert!(failed.is_error);
    assert_eq!(failed.duration_ms, Some(7));
    assert!(
        failed.payload["error"]
            .as_str()
            .unwrap()
            .starts_with("Exit code 1")
    );
    assert_eq!(failed.payload["interrupted"], json!(false));
}

#[test]
fn huge_results_are_cut_after_redaction() {
    let sb = Sandbox::new("hook-post-big");
    sb.user_policy(POLICY);
    let token = "ghp_0123456789abcdefghijklmnopqrstuvwxyzAB";
    // The secret straddles the cut point: it must be masked, not halved.
    let big = format!(
        "{}\n{token}\n{}",
        "a".repeat(32 * 1024 - 12),
        "é".repeat(20_000)
    );
    run_hook(
        &sb,
        post_tool_use(
            &sb,
            "PostToolUse",
            "Read",
            "toolu_big",
            json!({"tool_response": {"type": "text", "file": {"content": big}}}),
        ),
    );
    let results = events(&sb.db(), "tool_result");
    assert_eq!(results.len(), 1);
    let content = results[0].payload["result"]["file"]["content"]
        .as_str()
        .unwrap();
    assert!(content.len() < 33 * 1024, "{}", content.len());
    assert!(
        content.contains("…[truncated "),
        "{}",
        &content[content.len() - 60..]
    );
    assert!(
        !content.contains("ghp_0123"),
        "no fragment of the secret may survive"
    );
    assert_eq!(results[0].payload["truncated"], json!(1));
    assert_eq!(results[0].payload["redactions"], json!(1));
}

#[test]
fn grants_can_be_listed_and_revoked() {
    let sb = Sandbox::new("hook-grants");
    sb.user_policy(POLICY);
    let out = sb.command(&["grants"]).output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("No remembered approvals"));

    let out = sb
        .command(&["grants", "--revoke", "nope"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "revoking an unknown grant must fail");
}
