//! `agentgate wrap claude` / `agentgate unwrap claude`.
//!
//! Rewrites Claude Code's MCP config so every stdio server is started through
//! `agentgate run`, and installs the `PreToolUse` hook for built-in tools.
//!
//! Claude Code's config files are edited surgically: only the top-level
//! `mcpServers` / `hooks` value is replaced and the rest of the file is kept
//! byte for byte. That matters for `~/.claude.json`, which Claude Code itself
//! rewrites constantly and which can contain keys a generic JSON round-trip
//! would reorder or merge. Every edited file is backed up first.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Scope {
    /// `.mcp.json` and `.claude/settings.local.json` in the current directory.
    Project,
    /// `~/.claude.json` (user MCP servers) and `~/.claude/settings.json`.
    User,
}

pub struct WrapOptions {
    pub scope: Scope,
    /// Path written into configs for the agentgate binary.
    pub exe: String,
    pub dry_run: bool,
    pub hook: bool,
    pub cwd: PathBuf,
}

#[derive(Debug, Default)]
pub struct Report {
    pub wrapped: Vec<String>,
    pub unwrapped: Vec<String>,
    pub skipped: Vec<(String, String)>,
    pub hook: Option<String>,
    pub files: Vec<PathBuf>,
    pub backups: Vec<PathBuf>,
}

fn claude_config_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| agentgate_core::paths::user_home().join(".claude"))
}

pub fn mcp_config_path(scope: Scope, cwd: &Path) -> PathBuf {
    match scope {
        Scope::Project => cwd.join(".mcp.json"),
        Scope::User => match std::env::var_os("CLAUDE_CONFIG_DIR") {
            Some(dir) => PathBuf::from(dir).join(".claude.json"),
            None => agentgate_core::paths::user_home().join(".claude.json"),
        },
    }
}

pub fn settings_path(scope: Scope, cwd: &Path) -> PathBuf {
    match scope {
        Scope::Project => cwd.join(".claude").join("settings.local.json"),
        Scope::User => claude_config_dir().join("settings.json"),
    }
}

// ---------------------------------------------------------------------------
// Surgical JSON editing
// ---------------------------------------------------------------------------

/// Byte range of the value of top-level `key` in a JSON object document.
fn top_level_span(text: &str, key: &str) -> Result<Option<(usize, usize)>> {
    // Deserialize into a map of raw values: borrowed slices point into
    // `text`, so their offsets give the exact span. Duplicate keys elsewhere
    // in the document are irrelevant; duplicates of `key` are rejected.
    let map: Vec<(String, &RawValue)> = {
        #[derive(Deserialize)]
        struct Entries<'a>(#[serde(borrow, with = "entries")] Vec<(String, &'a RawValue)>);
        mod entries {
            use serde::de::{Deserializer, MapAccess, Visitor};
            use serde_json::value::RawValue;
            pub fn deserialize<'de, D: Deserializer<'de>>(
                d: D,
            ) -> Result<Vec<(String, &'de RawValue)>, D::Error> {
                struct V;
                impl<'de> Visitor<'de> for V {
                    type Value = Vec<(String, &'de RawValue)>;
                    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                        f.write_str("a JSON object")
                    }
                    fn visit_map<A: MapAccess<'de>>(
                        self,
                        mut m: A,
                    ) -> Result<Self::Value, A::Error> {
                        let mut out = Vec::new();
                        while let Some((k, v)) = m.next_entry::<String, &'de RawValue>()? {
                            out.push((k, v));
                        }
                        Ok(out)
                    }
                }
                d.deserialize_map(V)
            }
        }
        serde_json::from_str::<Entries<'_>>(text)
            .context("config is not a JSON object")?
            .0
    };
    let hits: Vec<&&RawValue> = map
        .iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v)
        .collect();
    match hits.as_slice() {
        [] => Ok(None),
        [raw] => {
            let start = raw.get().as_ptr() as usize - text.as_ptr() as usize;
            Ok(Some((start, start + raw.get().len())))
        }
        _ => bail!("config has more than one top-level `{key}`; fix it before wrapping"),
    }
}

/// Replace (or insert) the value of top-level `key`.
pub fn splice_top_level(text: &str, key: &str, value: &Value) -> Result<String> {
    let pretty = serde_json::to_string_pretty(value)?.replace('\n', "\n  ");
    if let Some((start, end)) = top_level_span(text, key)? {
        return Ok(format!("{}{}{}", &text[..start], pretty, &text[end..]));
    }
    let open = text.find('{').context("config is not a JSON object")?;
    let rest = &text[open + 1..];
    let empty = rest.trim_start().starts_with('}');
    let entry = format!("\n  {}: {}", serde_json::to_string(key)?, pretty);
    Ok(if empty {
        let close = open + 1 + rest.find('}').expect("checked above");
        format!("{}{{{}\n}}{}", &text[..open], entry, &text[close + 1..])
    } else {
        format!("{}{{{},{}", &text[..open], entry, rest)
    })
}

fn read_top_level(text: &str, key: &str) -> Result<Option<Value>> {
    Ok(match top_level_span(text, key)? {
        Some((s, e)) => Some(serde_json::from_str(&text[s..e])?),
        None => None,
    })
}

// ---------------------------------------------------------------------------
// MCP servers
// ---------------------------------------------------------------------------

fn is_agentgate(command: &str) -> bool {
    let name = command
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(command)
        .to_lowercase();
    name == "agentgate" || name == "agentgate.exe"
}

/// Wrap one server entry. Returns Err(reason) when it must be skipped.
pub fn wrap_entry(
    name: &str,
    entry: &mut Map<String, Value>,
    exe: &str,
) -> std::result::Result<(), String> {
    let ty = entry.get("type").and_then(Value::as_str).unwrap_or("stdio");
    if ty != "stdio" || entry.contains_key("url") {
        return Err(format!(
            "{ty} server (only stdio servers can be proxied in v1)"
        ));
    }
    let Some(command) = entry
        .get("command")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return Err("no command".into());
    };
    if is_agentgate(&command) {
        return Err("already wrapped".into());
    }
    let mut args = vec![
        json!("run"),
        json!("--name"),
        json!(name),
        json!("--"),
        json!(command),
    ];
    if let Some(old) = entry.get("args").and_then(Value::as_array) {
        args.extend(old.iter().cloned());
    }
    entry.insert("command".into(), json!(exe));
    entry.insert("args".into(), Value::Array(args));
    Ok(())
}

/// Undo `wrap_entry`. Returns false when the entry was not wrapped.
pub fn unwrap_entry(entry: &mut Map<String, Value>) -> bool {
    let Some(command) = entry.get("command").and_then(Value::as_str) else {
        return false;
    };
    if !is_agentgate(command) {
        return false;
    }
    let Some(args) = entry.get("args").and_then(Value::as_array).cloned() else {
        return false;
    };
    if args.first().and_then(Value::as_str) != Some("run") {
        return false;
    }
    let Some(sep) = args.iter().position(|a| a.as_str() == Some("--")) else {
        return false;
    };
    let Some(original) = args.get(sep + 1).and_then(Value::as_str).map(str::to_owned) else {
        return false;
    };
    let rest: Vec<Value> = args[sep + 2..].to_vec();
    entry.insert("command".into(), json!(original));
    entry.insert("args".into(), Value::Array(rest));
    true
}

// ---------------------------------------------------------------------------
// Hook
// ---------------------------------------------------------------------------

fn is_our_hook(h: &Value) -> bool {
    let cmd = h.get("command").and_then(Value::as_str).unwrap_or_default();
    let first_arg = h
        .get("args")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_str);
    (is_agentgate(cmd) && first_arg == Some("hook"))
        || cmd.ends_with("agentgate hook")
        || cmd.ends_with("agentgate.exe hook")
}

pub fn install_hook(hooks: &mut Value, exe: &str, timeout_secs: u64) -> bool {
    if !hooks.is_object() {
        *hooks = json!({});
    }
    let pre = hooks
        .as_object_mut()
        .expect("object")
        .entry("PreToolUse")
        .or_insert_with(|| json!([]));
    if !pre.is_array() {
        *pre = json!([]);
    }
    let groups = pre.as_array_mut().expect("array");
    let present = groups.iter().any(|g| {
        g.get("hooks")
            .and_then(Value::as_array)
            .is_some_and(|hs| hs.iter().any(is_our_hook))
    });
    if present {
        return false;
    }
    groups.push(json!({
        "matcher": "*",
        "hooks": [{ "type": "command", "command": exe, "args": ["hook"], "timeout": timeout_secs }]
    }));
    true
}

pub fn remove_hook(hooks: &mut Value) -> bool {
    let Some(groups) = hooks.get_mut("PreToolUse").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut removed = false;
    for g in groups.iter_mut() {
        if let Some(hs) = g.get_mut("hooks").and_then(Value::as_array_mut) {
            let before = hs.len();
            hs.retain(|h| !is_our_hook(h));
            removed |= hs.len() != before;
        }
    }
    groups.retain(|g| {
        g.get("hooks")
            .and_then(Value::as_array)
            .is_none_or(|hs| !hs.is_empty())
    });
    if groups.is_empty() {
        if let Some(obj) = hooks.as_object_mut() {
            obj.remove("PreToolUse");
        }
    }
    removed
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

fn backup(path: &Path) -> Result<PathBuf> {
    let dir = agentgate_core::paths::agentgate_home().join("backups");
    std::fs::create_dir_all(&dir)?;
    let stamp = agentgate_store::now_ms();
    let flat: String = path
        .to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dest = dir.join(format!("{stamp}-{}", flat.trim_start_matches('_')));
    std::fs::copy(path, &dest).with_context(|| format!("backing up {}", path.display()))?;
    Ok(dest)
}

fn write_file(path: &Path, text: &str, report: &mut Report, dry_run: bool) -> Result<()> {
    report.files.push(path.to_path_buf());
    if dry_run {
        return Ok(());
    }
    if path.exists() {
        report.backups.push(backup(path)?);
    } else if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Write to a temp file and rename, so a crash never leaves half a config.
    let tmp = path.with_extension("agentgate-tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

fn edit_servers(
    text: &str,
    f: &mut dyn FnMut(&str, &mut Map<String, Value>),
) -> Result<Option<String>> {
    let Some(mut servers) = read_top_level(text, "mcpServers")? else {
        return Ok(None);
    };
    let Some(map) = servers.as_object_mut() else {
        bail!("`mcpServers` is not an object")
    };
    for (name, entry) in map.iter_mut() {
        if let Some(obj) = entry.as_object_mut() {
            f(name, obj);
        }
    }
    Ok(Some(splice_top_level(text, "mcpServers", &servers)?))
}

pub fn wrap(opts: &WrapOptions, hook_timeout: u64) -> Result<Report> {
    let mut report = Report::default();
    let mcp = mcp_config_path(opts.scope, &opts.cwd);
    if mcp.exists() {
        let text = std::fs::read_to_string(&mcp)?;
        let mut changed = false;
        let new = edit_servers(
            &text,
            &mut |name, entry| match wrap_entry(name, entry, &opts.exe) {
                Ok(()) => {
                    changed = true;
                    report.wrapped.push(name.to_owned());
                }
                Err(why) => report.skipped.push((name.to_owned(), why)),
            },
        )?;
        if let (true, Some(new)) = (changed, new) {
            write_file(&mcp, &new, &mut report, opts.dry_run)?;
        }
    }

    if opts.hook {
        let settings = settings_path(opts.scope, &opts.cwd);
        let text = if settings.exists() {
            std::fs::read_to_string(&settings)?
        } else {
            "{}\n".to_owned()
        };
        let mut hooks = read_top_level(&text, "hooks")?.unwrap_or_else(|| json!({}));
        if install_hook(&mut hooks, &opts.exe, hook_timeout) {
            let new = splice_top_level(&text, "hooks", &hooks)?;
            write_file(&settings, &new, &mut report, opts.dry_run)?;
            report.hook = Some(format!("installed in {}", settings.display()));
        } else {
            report.hook = Some(format!("already installed in {}", settings.display()));
        }
    }
    Ok(report)
}

pub fn unwrap(opts: &WrapOptions) -> Result<Report> {
    let mut report = Report::default();
    let mcp = mcp_config_path(opts.scope, &opts.cwd);
    if mcp.exists() {
        let text = std::fs::read_to_string(&mcp)?;
        let mut changed = false;
        let new = edit_servers(&text, &mut |name, entry| {
            if unwrap_entry(entry) {
                changed = true;
                report.unwrapped.push(name.to_owned());
            }
        })?;
        if let (true, Some(new)) = (changed, new) {
            write_file(&mcp, &new, &mut report, opts.dry_run)?;
        }
    }
    if opts.hook {
        let settings = settings_path(opts.scope, &opts.cwd);
        if settings.exists() {
            let text = std::fs::read_to_string(&settings)?;
            if let Some(mut hooks) = read_top_level(&text, "hooks")? {
                if remove_hook(&mut hooks) {
                    let new = splice_top_level(&text, "hooks", &hooks)?;
                    write_file(&settings, &new, &mut report, opts.dry_run)?;
                    report.hook = Some(format!("removed from {}", settings.display()));
                }
            }
        }
    }
    Ok(report)
}

/// Is the hook installed for this scope? Used by `doctor`.
pub fn hook_installed(scope: Scope, cwd: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(settings_path(scope, cwd)) else {
        return false;
    };
    let Ok(Some(hooks)) = read_top_level(&text, "hooks") else {
        return false;
    };
    hooks
        .get("PreToolUse")
        .and_then(Value::as_array)
        .is_some_and(|gs| {
            gs.iter().any(|g| {
                g.get("hooks")
                    .and_then(Value::as_array)
                    .is_some_and(|hs| hs.iter().any(is_our_hook))
            })
        })
}

/// Names of wrapped and unwrapped stdio servers in a config. Used by `doctor`.
pub fn server_status(scope: Scope, cwd: &Path) -> Option<(Vec<String>, Vec<String>)> {
    let text = std::fs::read_to_string(mcp_config_path(scope, cwd)).ok()?;
    let servers = read_top_level(&text, "mcpServers").ok()??;
    let mut wrapped = Vec::new();
    let mut plain = Vec::new();
    for (name, entry) in servers.as_object()? {
        let ty = entry.get("type").and_then(Value::as_str).unwrap_or("stdio");
        if ty != "stdio" {
            continue;
        }
        match entry.get("command").and_then(Value::as_str) {
            Some(c) if is_agentgate(c) => wrapped.push(name.clone()),
            Some(_) => plain.push(name.clone()),
            None => {}
        }
    }
    Some((wrapped, plain))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splice_keeps_the_rest_of_the_file() {
        let text = "{\n  \"b\": 1,\n  \"mcpServers\": {\"x\": {}},\n  \"a\": [1,2]\n}\n";
        let out = splice_top_level(text, "mcpServers", &json!({"y": 1})).unwrap();
        assert_eq!(
            out,
            "{\n  \"b\": 1,\n  \"mcpServers\": {\n    \"y\": 1\n  },\n  \"a\": [1,2]\n}\n"
        );
    }

    #[test]
    fn splice_inserts_missing_keys() {
        assert_eq!(
            splice_top_level("{}", "hooks", &json!({})).unwrap(),
            "{\n  \"hooks\": {}\n}"
        );
        assert_eq!(
            splice_top_level("{\n  \"a\": 1\n}", "hooks", &json!(1)).unwrap(),
            "{\n  \"hooks\": 1,\n  \"a\": 1\n}"
        );
    }

    #[test]
    fn splice_tolerates_duplicate_keys_elsewhere() {
        // ~/.claude.json can contain project keys that differ only in case;
        // those must survive untouched.
        let text = r#"{"projects":{"C:/a":{"x":1},"c:/a":{"x":2}},"mcpServers":{}}"#;
        let out = splice_top_level(text, "mcpServers", &json!({"s": {}})).unwrap();
        assert!(out.starts_with(r#"{"projects":{"C:/a":{"x":1},"c:/a":{"x":2}},"mcpServers":"#));
    }

    #[test]
    fn wrap_and_unwrap_round_trip() {
        let mut e: Map<String, Value> = serde_json::from_value(json!({
            "type": "stdio", "command": "npx", "args": ["-y", "@scope/server"], "env": {"K": "V"}
        }))
        .unwrap();
        let original = e.clone();
        wrap_entry("gh", &mut e, "C:/bin/agentgate.exe").unwrap();
        assert_eq!(
            e["args"],
            json!(["run", "--name", "gh", "--", "npx", "-y", "@scope/server"])
        );
        assert_eq!(
            wrap_entry("gh", &mut e, "agentgate").unwrap_err(),
            "already wrapped"
        );
        assert!(unwrap_entry(&mut e));
        assert_eq!(e, original);
    }

    #[test]
    fn http_servers_are_skipped() {
        let mut e: Map<String, Value> =
            serde_json::from_value(json!({"type": "http", "url": "https://x"})).unwrap();
        assert!(wrap_entry("x", &mut e, "agentgate").is_err());
    }

    #[test]
    fn hook_install_is_idempotent_and_removable() {
        let mut hooks = json!({"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "other.sh"}]}]});
        assert!(install_hook(&mut hooks, "C:/bin/agentgate.exe", 150));
        assert!(!install_hook(&mut hooks, "C:/bin/agentgate.exe", 150));
        assert_eq!(hooks["PreToolUse"].as_array().unwrap().len(), 2);
        assert!(remove_hook(&mut hooks));
        assert_eq!(
            hooks,
            json!({"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "other.sh"}]}]})
        );
    }
}
