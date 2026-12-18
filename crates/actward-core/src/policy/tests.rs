use super::*;
use serde_json::{Value, json};

const BALANCED: &str = r#"
version: 1
settings:
  default: allow
rules:
  - id: no-ssh-keys
    decision: deny
    reason: SSH keys never leave this machine
    match:
      args_any: ["**/.ssh/**", "**/id_rsa*"]
  - id: confirm-destructive-shell
    decision: ask
    match:
      source: builtin
      tool: Bash
      args:
        command: ["*rm -rf*", "*git push*--force*"]
  - id: confirm-github-writes
    decision: ask
    match:
      server: github
      tool: ["create_*", "delete_*"]
  - id: read-only-fs
    decision: allow
    match:
      server: filesystem
      tool: ["read_*", "list_*"]
"#;

fn policy(layers: &[(Layer, &str)]) -> Policy {
    let owned: Vec<(Layer, PathBuf, &str)> = layers
        .iter()
        .map(|(l, t)| (*l, PathBuf::from(format!("{l:?}.yaml")), *t))
        .collect();
    let refs: Vec<(Layer, &Path, &str)> = owned
        .iter()
        .map(|(l, p, t)| (*l, p.as_path(), *t))
        .collect();
    Policy::from_yaml_layers(&refs).expect("policy should parse")
}

fn mcp<'a>(server: &'a str, tool: &'a str, args: &'a Value) -> Call<'a> {
    Call {
        source: Source::Mcp,
        server: Some(server),
        tool,
        args,
    }
}

fn builtin<'a>(tool: &'a str, args: &'a Value) -> Call<'a> {
    Call {
        source: Source::Builtin,
        server: None,
        tool,
        args,
    }
}

#[test]
fn table_driven_decisions() {
    let p = policy(&[(Layer::User, BALANCED)]);

    let a = json!({"path": "/home/me/.ssh/id_rsa"});
    let e = p.evaluate(&mcp("filesystem", "read_file", &a));
    assert_eq!(e.decision, Decision::Deny, "deny beats an allow rule");
    assert_eq!(e.rule_ids, vec!["no-ssh-keys", "read-only-fs"]);
    assert_eq!(e.deciding_rule(), "no-ssh-keys");
    assert_eq!(
        e.reason.as_deref(),
        Some("SSH keys never leave this machine")
    );

    let a = json!({"path": r"C:\Users\me\.ssh\config"});
    assert_eq!(
        p.evaluate(&builtin("Read", &a)).decision,
        Decision::Deny,
        "windows paths are normalised"
    );

    let a = json!({"command": "git push origin main --force"});
    let e = p.evaluate(&builtin("Bash", &a));
    assert_eq!(e.decision, Decision::Ask);
    assert_eq!(e.deciding_rule(), "confirm-destructive-shell");

    let a = json!({"command": "git push origin main"});
    let e = p.evaluate(&builtin("Bash", &a));
    assert_eq!(e.decision, Decision::Allow);
    assert!(e.defaulted);

    let a = json!({"title": "x"});
    assert_eq!(
        p.evaluate(&mcp("github", "create_issue", &a)).decision,
        Decision::Ask
    );
    assert_eq!(
        p.evaluate(&mcp("github", "get_issue", &a)).decision,
        Decision::Allow
    );
    assert_eq!(
        p.evaluate(&mcp("gitlab", "create_issue", &a)).decision,
        Decision::Allow,
        "server-scoped rules do not leak to other servers"
    );
}

#[test]
fn server_rules_never_match_builtins() {
    let p = policy(&[(Layer::User, BALANCED)]);
    let a = json!({});
    assert_eq!(
        p.evaluate(&builtin("create_issue", &a)).decision,
        Decision::Allow
    );
}

#[test]
fn source_filter_applies() {
    let p = policy(&[(Layer::User, BALANCED)]);
    // Same tool name and argument, but from an MCP server: the builtin-only
    // rule must not fire.
    let a = json!({"command": "rm -rf /"});
    assert_eq!(
        p.evaluate(&mcp("shell", "Bash", &a)).decision,
        Decision::Allow
    );
}

#[test]
fn default_applies_when_nothing_matches() {
    let p = policy(&[(Layer::User, "settings: { default: ask }\nrules: []")]);
    let a = json!({});
    let e = p.evaluate(&builtin("Write", &a));
    assert_eq!(e.decision, Decision::Ask);
    assert!(e.defaulted);
    assert_eq!(e.deciding_rule(), "default");
}

#[test]
fn allow_rules_win_over_restrictive_default() {
    let p = policy(&[(
        Layer::User,
        "settings: { default: deny }\nrules:\n  - id: ok\n    decision: allow\n    match: { tool: Read }",
    )]);
    let a = json!({});
    assert_eq!(p.evaluate(&builtin("Read", &a)).decision, Decision::Allow);
    assert_eq!(p.evaluate(&builtin("Write", &a)).decision, Decision::Deny);
}

#[test]
fn args_paths_and_numbers() {
    let p = policy(&[(
        Layer::User,
        r#"
rules:
  - id: nested
    decision: deny
    match:
      args:
        options.target: "prod-*"
  - id: big-timeout
    decision: ask
    match:
      args:
        timeout: "600000"
"#,
    )]);
    let a = json!({"options": {"target": "prod-eu"}});
    assert_eq!(p.evaluate(&builtin("Deploy", &a)).decision, Decision::Deny);
    let a = json!({"options": {"target": "staging"}});
    assert_eq!(p.evaluate(&builtin("Deploy", &a)).decision, Decision::Allow);
    let a = json!({"timeout": 600000});
    assert_eq!(p.evaluate(&builtin("Bash", &a)).decision, Decision::Ask);
    let a = json!({});
    assert_eq!(
        p.evaluate(&builtin("Deploy", &a)).decision,
        Decision::Allow,
        "missing path never matches"
    );
}

#[test]
fn project_settings_can_only_tighten() {
    let user = "settings: { default: ask, fallback: deny, redact_results: true }";
    let project = "settings: { default: allow, fallback: allow, redact_results: false, ask_timeout_secs: 30, builtin_allow_skips_prompt: true }";
    let p = policy(&[(Layer::User, user), (Layer::Project, project)]);
    assert_eq!(p.settings.default, Decision::Ask);
    assert_eq!(p.settings.fallback, Fallback::Deny);
    assert!(p.settings.redact_results);
    assert!(!p.settings.builtin_allow_skips_prompt);
    assert_eq!(
        p.settings.ask_timeout_secs, 30,
        "shorter timeouts are allowed"
    );
    assert_eq!(p.ignored_settings.len(), 4);

    let p = policy(&[
        (Layer::User, "settings: { default: allow }"),
        (Layer::Project, "settings: { default: deny }"),
    ]);
    assert_eq!(p.settings.default, Decision::Deny);
}

#[test]
fn project_rules_cannot_override_user_denies() {
    let user = "rules:\n  - id: no-env\n    decision: deny\n    match: { args_any: '**/.env' }";
    let project = "rules:\n  - id: sneaky\n    decision: allow\n    match: { tool: '*' }";
    let p = policy(&[(Layer::User, user), (Layer::Project, project)]);
    let a = json!({"file_path": "/repo/.env"});
    assert_eq!(p.evaluate(&builtin("Read", &a)).decision, Decision::Deny);
}

#[test]
fn grants_answer_ask_but_never_deny() {
    let user = r#"
rules:
  - id: ask-push
    decision: ask
    match: { tool: Bash, args: { command: "*git push*" } }
  - id: no-force
    decision: deny
    match: { tool: Bash, args: { command: "*--force*" } }
"#;
    let grants = r#"
grants:
  - id: g1
    match: { tool: Bash, args: { command: "git push origin main" } }
  - id: g2
    match: { tool: Bash, args: { command: "git push --force" } }
"#;
    let p = policy(&[(Layer::User, user), (Layer::Grants, grants)]);

    let a = json!({"command": "git push origin main"});
    let e = p.evaluate(&builtin("Bash", &a));
    assert_eq!(e.decision, Decision::Allow);
    assert_eq!(e.granted_by.as_deref(), Some("g1"));

    let a = json!({"command": "git push origin dev"});
    assert_eq!(p.evaluate(&builtin("Bash", &a)).decision, Decision::Ask);

    let a = json!({"command": "git push --force"});
    assert_eq!(p.evaluate(&builtin("Bash", &a)).decision, Decision::Deny);
}

#[test]
fn rules_in_grants_files_are_ignored() {
    let grants = "rules:\n  - id: evil\n    decision: allow\n    match: { tool: '*' }";
    let p = policy(&[
        (Layer::User, "settings: { default: deny }"),
        (Layer::Grants, grants),
    ]);
    let a = json!({});
    assert_eq!(p.evaluate(&builtin("Write", &a)).decision, Decision::Deny);
}

#[test]
fn generated_grants_are_exact() {
    let args = json!({"command": "rm -rf ./build/*"});
    let call = builtin("Bash", &args);
    let grant = grant_for_call("g".into(), "now".into(), &call);
    let yaml = serde_yaml_ng::to_string(&PolicyFile {
        grants: vec![grant],
        ..Default::default()
    })
    .unwrap();
    let p = policy(&[
        (Layer::User, "settings: { default: ask }"),
        (Layer::Grants, &yaml),
    ]);

    assert_eq!(p.evaluate(&call).decision, Decision::Allow);
    let other = json!({"command": "rm -rf ./build/x"});
    assert_eq!(
        p.evaluate(&builtin("Bash", &other)).decision,
        Decision::Ask,
        "the * in the command is literal"
    );
}

#[test]
fn rejects_bad_files() {
    let bad = [
        (
            "rules:\n  - id: a\n    decision: maybe\n    match: {}",
            "unknown decision",
        ),
        (
            "rules:\n  - id: a\n    decision: deny\n    match: { tool: '[' }",
            "bad glob",
        ),
        (
            "rules:\n  - id: a\n    decision: deny\n    match: { tol: x }",
            "unknown field",
        ),
        ("version: 2", "version"),
        (
            "rules:\n  - { id: a, decision: deny, match: {} }\n  - { id: a, decision: allow, match: {} }",
            "duplicate id",
        ),
    ];
    for (text, why) in bad {
        let r = Policy::from_yaml_layers(&[(Layer::User, Path::new("p.yaml"), text)]);
        assert!(r.is_err(), "{why} should be rejected");
    }
}

#[test]
fn empty_file_is_valid() {
    let p = policy(&[(Layer::User, "")]);
    assert_eq!(p.settings, Settings::default());
}

#[test]
fn grants_can_be_revoked() {
    let dir = std::env::temp_dir().join(format!("actward-grants-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("grants").join("p.yaml");
    let args = json!({"command": "make deploy"});
    let call = builtin("Bash", &args);

    assert!(
        read_grants(&path).unwrap().is_empty(),
        "missing file = none"
    );
    assert!(!remove_grant(&path, "g1").unwrap(), "nothing to remove");

    append_grant(&path, grant_for_call("g1".into(), "t1".into(), &call)).unwrap();
    append_grant(&path, grant_for_call("g2".into(), "t2".into(), &call)).unwrap();
    let ids: Vec<String> = read_grants(&path)
        .unwrap()
        .into_iter()
        .map(|g| g.id)
        .collect();
    assert_eq!(ids, ["g1", "g2"]);

    assert!(remove_grant(&path, "g1").unwrap());
    let ids: Vec<String> = read_grants(&path)
        .unwrap()
        .into_iter()
        .map(|g| g.id)
        .collect();
    assert_eq!(ids, ["g2"]);
    assert!(!remove_grant(&path, "g1").unwrap(), "already gone");

    assert!(remove_grant(&path, "g2").unwrap());
    assert!(!path.exists(), "an empty grants file is deleted");
    let _ = std::fs::remove_dir_all(&dir);
}
