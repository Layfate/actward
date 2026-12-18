//! `actward wrap claude` / `unwrap claude` on fixture configs.

mod common;

use common::*;
use serde_json::{Value, json};

const MCP_JSON: &str = r#"{
  "mcpServers": {
    "github": {
      "type": "stdio",
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-github"],
      "env": { "GITHUB_TOKEN": "${GITHUB_TOKEN}" }
    },
    "docs": {
      "type": "http",
      "url": "https://example.com/mcp"
    },
    "local": {
      "command": "python",
      "args": ["server.py"]
    }
  }
}
"#;

fn read_json(path: &std::path::Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn wrap_is_idempotent_and_unwrap_restores() {
    let sb = Sandbox::new("wrap");
    let mcp = sb.project().join(".mcp.json");
    std::fs::write(&mcp, MCP_JSON).unwrap();

    let out = sb
        .command(&["wrap", "claude", "--command", "actward"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains("Wrapped MCP servers: github, local"),
        "{stdout}"
    );
    assert!(stdout.contains("skipped docs"), "{stdout}");

    let v = read_json(&mcp);
    assert_eq!(v["mcpServers"]["github"]["command"], "actward");
    assert_eq!(
        v["mcpServers"]["github"]["args"],
        json!([
            "run",
            "--name",
            "github",
            "--",
            "npx",
            "-y",
            "@modelcontextprotocol/server-github"
        ])
    );
    assert_eq!(
        v["mcpServers"]["github"]["env"],
        json!({ "GITHUB_TOKEN": "${GITHUB_TOKEN}" })
    );
    assert_eq!(
        v["mcpServers"]["docs"],
        json!({ "type": "http", "url": "https://example.com/mcp" })
    );

    let settings = read_json(&sb.project().join(".claude/settings.local.json"));
    let hook = &settings["hooks"]["PreToolUse"][0]["hooks"][0];
    assert_eq!(hook["command"], "actward");
    assert_eq!(hook["args"], json!(["hook"]));
    for event in ["PostToolUse", "PostToolUseFailure"] {
        let h = &settings["hooks"][event][0]["hooks"][0];
        assert_eq!(h["command"], "actward", "{event}");
        assert_eq!(h["args"], json!(["hook"]), "{event}");
    }

    // A starter policy was created in the Actward home.
    assert!(sb.home().join("policy.yaml").exists());
    // Backups were taken.
    assert!(
        std::fs::read_dir(sb.home().join("backups"))
            .unwrap()
            .count()
            >= 1
    );

    // Wrapping again changes nothing.
    let before = std::fs::read_to_string(&mcp).unwrap();
    let out = sb
        .command(&["wrap", "claude", "--command", "actward"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("already wrapped"));
    assert_eq!(std::fs::read_to_string(&mcp).unwrap(), before);
    let settings2 = read_json(&sb.project().join(".claude/settings.local.json"));
    assert_eq!(
        settings2["hooks"]["PreToolUse"].as_array().unwrap().len(),
        1
    );

    // Unwrap restores the original structure.
    let out = sb.command(&["unwrap", "claude"]).output().unwrap();
    assert!(out.status.success());
    assert_eq!(
        read_json(&mcp),
        serde_json::from_str::<Value>(MCP_JSON).unwrap()
    );
    let settings3 = read_json(&sb.project().join(".claude/settings.local.json"));
    assert_eq!(settings3["hooks"], json!({}));
}

#[test]
fn dry_run_writes_nothing() {
    let sb = Sandbox::new("wrap-dry");
    let mcp = sb.project().join(".mcp.json");
    std::fs::write(&mcp, MCP_JSON).unwrap();
    let out = sb
        .command(&["wrap", "claude", "--dry-run"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("(dry run)"));
    assert_eq!(std::fs::read_to_string(&mcp).unwrap(), MCP_JSON);
    assert!(!sb.project().join(".claude").exists());
}

#[test]
fn policy_check_explains_decisions() {
    let sb = Sandbox::new("policy-check");
    let out = sb.command(&["init"]).output().unwrap();
    assert!(out.status.success());
    let out = sb
        .command(&[
            "policy",
            "check",
            "--tool",
            "Bash",
            "--args",
            r#"{"command":"git reset --hard HEAD~3"}"#,
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains("→ ASK  (rule: confirm-destructive-shell"),
        "{stdout}"
    );

    let out = sb
        .command(&[
            "policy",
            "check",
            "--tool",
            "Read",
            "--args",
            r#"{"file_path":"C:\\Users\\me\\.ssh\\id_ed25519"}"#,
        ])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("→ DENY  (rule: no-credential-files"));
}

#[test]
fn every_template_is_valid() {
    for (name, _) in [("balanced", ()), ("strict", ()), ("observe", ())] {
        let sb = Sandbox::new(&format!("tpl-{name}"));
        let out = sb.command(&["init", "--template", name]).output().unwrap();
        assert!(out.status.success());
        let out = sb.command(&["policy", "check"]).output().unwrap();
        assert!(
            out.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
