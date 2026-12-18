//! Smaller commands: logs, policy check, init, doctor, pins, ui.

use crate::client::Client;
use crate::wrap::{self, Scope};
use actward_core::Source;
use actward_core::paths;
use actward_core::policy::{Call, Layer, Policy, PolicySources};
use actward_store::{EventRow, Store};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

// -- logs -------------------------------------------------------------------------

pub fn logs(follow: bool, json: bool, limit: i64, session: Option<String>) -> Result<()> {
    let store = Store::open(&paths::db_path())?;
    let mut rows = match &session {
        Some(s) => store.session_events(s, 0, 100_000)?,
        None => {
            let mut r = store.recent_events(limit, None)?;
            r.reverse();
            r
        }
    };
    if session.is_some() && rows.len() as i64 > limit {
        rows.drain(..rows.len() - limit as usize);
    }
    let mut last = rows
        .last()
        .map(|r| r.id)
        .unwrap_or_else(|| store.latest_event_id().unwrap_or(0));
    for r in &rows {
        print_event(r, json);
    }
    if !follow {
        return Ok(());
    }
    loop {
        std::thread::sleep(Duration::from_millis(400));
        for r in store.events_after(last, 500)? {
            last = r.id;
            if session.as_ref().is_none_or(|s| s == &r.session_id) {
                print_event(&r, json);
            }
        }
    }
}

fn print_event(r: &EventRow, json: bool) {
    if json {
        println!("{}", serde_json::to_string(r).unwrap_or_default());
        return;
    }
    let time = format_time(r.ts);
    let origin = match (&r.source, &r.server_name) {
        (_, Some(s)) => s.clone(),
        (Some(src), None) => src.clone(),
        _ => "-".into(),
    };
    let decision = r.decision.as_deref().unwrap_or("");
    let tool = r.tool.as_deref().unwrap_or("");
    let rules = if r.rule_ids.is_empty() {
        String::new()
    } else {
        format!("[{}]", r.rule_ids.join(","))
    };
    let extra = match r.kind.as_str() {
        "tool_call" => summarize(&r.payload["arguments"]),
        "tool_result" => format!(
            "{}{}",
            r.duration_ms.map(|d| format!("{d}ms")).unwrap_or_default(),
            if r.is_error { " error" } else { "" }
        ),
        "approval" => r.payload["status"].as_str().unwrap_or("").to_owned(),
        "tools_changed" => summarize(&r.payload["diff"]),
        "server_exit" => format!("exit {}", r.payload["exit_code"]),
        _ => String::new(),
    };
    println!(
        "{time}  {:<13} {:<16} {:<6} {:<24} {} {}",
        r.kind,
        trunc(&origin, 16),
        decision,
        trunc(tool, 24),
        rules,
        extra
    );
}

fn summarize(v: &Value) -> String {
    let s = v.to_string();
    trunc(&s, 100)
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_owned()
    } else {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    }
}

/// HH:MM:SS in UTC; the audit log stores milliseconds since the epoch.
fn format_time(ms: i64) -> String {
    let secs = ms / 1000;
    let (h, m, s) = ((secs / 3600) % 24, (secs / 60) % 60, secs % 60);
    format!("{h:02}:{m:02}:{s:02}Z")
}

// -- policy -------------------------------------------------------------------------

pub fn policy_check(
    cwd: &Path,
    file: Option<PathBuf>,
    test: Option<String>,
    source: Source,
    server: Option<String>,
    tool: Option<String>,
) -> Result<bool> {
    let policy = match &file {
        Some(f) => {
            let text =
                std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))?;
            Policy::from_yaml_layers(&[(Layer::User, f.as_path(), &text)])?
        }
        None => PolicySources::for_cwd(cwd).load()?,
    };

    println!("Policy files:");
    for f in &policy.files {
        println!(
            "  {:<8} {} {}",
            format!("{:?}", f.layer).to_lowercase(),
            f.path.display(),
            if f.exists { "" } else { "(not present)" }
        );
    }
    println!("\nSettings:");
    let s = &policy.settings;
    println!(
        "  default: {}   fallback: {:?}   ask_timeout_secs: {}",
        s.default, s.fallback, s.ask_timeout_secs
    );
    println!(
        "  redact_results: {}   on_tool_change: {:?}   builtin_ask: {:?}",
        s.redact_results, s.on_tool_change, s.builtin_ask
    );
    for ignored in &policy.ignored_settings {
        println!("  ignored project setting (would loosen policy): {ignored}");
    }
    println!(
        "\nRules ({}), most restrictive match wins:",
        policy.rules.len()
    );
    for r in &policy.rules {
        let m = serde_json::to_string(&r.spec).unwrap_or_default();
        println!(
            "  {:<6} {:<28} {:<8} {}",
            r.decision.as_str(),
            trunc(&r.id, 28),
            format!("{:?}", r.layer).to_lowercase(),
            m
        );
    }
    if !policy.grants.is_empty() {
        println!("\nGrants ({}):", policy.grants.len());
        for g in &policy.grants {
            println!(
                "  {:<28} {}",
                g.id,
                serde_json::to_string(&g.spec).unwrap_or_default()
            );
        }
    }

    if let Some(tool) = tool {
        let args: Value = match test {
            Some(t) => serde_json::from_str(&t).context("--args must be JSON")?,
            None => serde_json::json!({}),
        };
        let eval = policy.evaluate(&Call {
            source,
            server: server.as_deref(),
            tool: &tool,
            args: &args,
        });
        println!(
            "\nTest: {source} {}{tool} {args}",
            server
                .as_deref()
                .map(|s| format!("{s}/"))
                .unwrap_or_default()
        );
        println!(
            "  → {}  (rule: {}{}{})",
            eval.decision.as_str().to_uppercase(),
            eval.deciding_rule(),
            if eval.rule_ids.len() > 1 {
                format!("; also matched {}", eval.rule_ids[1..].join(", "))
            } else {
                String::new()
            },
            eval.granted_by
                .as_deref()
                .map(|g| format!("; granted by {g}"))
                .unwrap_or_default()
        );
    }
    println!("\nOK");
    Ok(true)
}

// -- init -------------------------------------------------------------------------

pub const TEMPLATES: &[(&str, &str)] = &[
    (
        "balanced",
        include_str!("../../../examples/policies/balanced.yaml"),
    ),
    (
        "strict",
        include_str!("../../../examples/policies/strict.yaml"),
    ),
    (
        "observe",
        include_str!("../../../examples/policies/observe.yaml"),
    ),
];

pub fn template(name: &str) -> Result<&'static str> {
    TEMPLATES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, t)| *t)
        .with_context(|| format!("unknown template `{name}` (choose balanced, strict or observe)"))
}

/// Write a policy template. Returns false when the file exists and `force`
/// is off.
pub fn init(path: &Path, name: &str, force: bool) -> Result<bool> {
    let text = template(name)?;
    if path.exists() && !force {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)?;
    Ok(true)
}

// -- pins -------------------------------------------------------------------------

pub fn pins(accept: Option<String>) -> Result<()> {
    let mut store = Store::open(&paths::db_path())?;
    if let Some(server) = accept {
        let n = store.accept_seen(&server)?;
        if n == 0 {
            bail!("no tools seen for server `{server}`");
        }
        println!("Pinned {n} tools for `{server}`.");
        return Ok(());
    }
    let servers = store.pinned_servers()?;
    if servers.is_empty() {
        println!("No MCP servers seen yet.");
    }
    for server in servers {
        let d = actward_core::pin::diff(&store.pins(&server)?, &store.seen(&server)?);
        let count = store.pin_rows(&server)?.len();
        if d.is_empty() {
            println!("{server}: {count} tools pinned, unchanged");
        } else {
            println!(
                "{server}: CHANGED  added {:?}  changed {:?}  removed {:?}\n  review, then run `actward pins --accept {server}`",
                d.added, d.changed, d.removed
            );
        }
    }
    Ok(())
}

// -- grants -------------------------------------------------------------------------

/// List this project's remembered approvals, or revoke one.
pub fn grants(cwd: &Path, revoke: Option<String>) -> Result<()> {
    let sources = PolicySources::for_cwd(cwd);
    if let Some(id) = revoke {
        if !actward_core::policy::remove_grant(&sources.grants, &id)? {
            bail!(
                "no remembered approval `{id}` for {} (see `actward grants`)",
                sources.project_root.display()
            );
        }
        println!("Revoked `{id}`. Running agents ask again for matching calls within a second.");
        return Ok(());
    }
    let grants = actward_core::policy::read_grants(&sources.grants)?;
    if grants.is_empty() {
        println!(
            "No remembered approvals for {}.",
            sources.project_root.display()
        );
        return Ok(());
    }
    println!(
        "Remembered approvals for {} ({}):",
        sources.project_root.display(),
        sources.grants.display()
    );
    for g in &grants {
        println!(
            "  {}  {}{}",
            g.id,
            serde_json::to_string(&g.matcher)?,
            g.created_at
                .as_deref()
                .map(|t| format!("  (since {t})"))
                .unwrap_or_default()
        );
    }
    println!("Revoke one with `actward grants --revoke <id>`.");
    Ok(())
}

// -- ui -----------------------------------------------------------------------------

pub fn dashboard_url(port: u16) -> Result<String> {
    let token = std::fs::read_to_string(paths::token_path())
        .context("no daemon token yet; start the daemon with `actward serve`")?;
    Ok(format!("http://127.0.0.1:{port}/#token={}", token.trim()))
}

pub fn open_in_browser(url: &str) {
    #[cfg(windows)]
    let r = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(url).spawn();
    if let Err(e) = r {
        eprintln!("could not open a browser ({e}); open the URL yourself");
    }
}

// -- doctor -------------------------------------------------------------------------

pub async fn doctor(cwd: &Path, port: u16) -> Result<bool> {
    let mut ok = true;
    let mut check = |good: bool, warn_only: bool, msg: String| {
        let mark = if good {
            "ok  "
        } else if warn_only {
            "warn"
        } else {
            "FAIL"
        };
        if !good && !warn_only {
            ok = false;
        }
        println!("[{mark}] {msg}");
    };

    let home = paths::actward_home();
    check(true, false, format!("Actward home: {}", home.display()));

    let sources = PolicySources::for_cwd(cwd);
    match sources.load() {
        Ok(p) => {
            let present: Vec<String> = p
                .files
                .iter()
                .filter(|f| f.exists)
                .map(|f| f.path.display().to_string())
                .collect();
            check(
                !present.is_empty(),
                true,
                if present.is_empty() {
                    "no policy files; everything is allowed and logged. Run `actward init`.".into()
                } else {
                    format!(
                        "policy valid: {} rules from {}",
                        p.rules.len(),
                        present.join(", ")
                    )
                },
            );
        }
        Err(e) => check(false, false, format!("policy invalid: {e}")),
    }

    match Store::open(&paths::db_path()) {
        Ok(s) => check(
            true,
            false,
            format!(
                "audit log: {} ({} sessions)",
                paths::db_path().display(),
                s.stats().map(|s| s.sessions).unwrap_or(0)
            ),
        ),
        Err(e) => check(false, false, format!("audit log cannot be opened: {e}")),
    }

    match Client::discover(port) {
        None => check(
            false,
            true,
            "daemon token missing; run `actward serve` once".into(),
        ),
        Some(c) => match c.health().await {
            Ok(h) => check(
                true,
                false,
                format!(
                    "daemon running on 127.0.0.1:{port} (v{}, pid {})",
                    h.version, h.pid
                ),
            ),
            Err(_) => check(
                false,
                true,
                format!("daemon not running on 127.0.0.1:{port}; `ask` rules use the fallback"),
            ),
        },
    }

    match which::which("actward") {
        Ok(p) => check(true, false, format!("actward on PATH: {}", p.display())),
        Err(_) => check(
            false,
            true,
            "actward is not on PATH (wrap writes the absolute path, so this is fine)".into(),
        ),
    }

    for scope in [Scope::Project, Scope::User] {
        let label = format!("{scope:?}").to_lowercase();
        match wrap::server_status(scope, cwd) {
            Some((wrapped, plain)) => check(
                plain.is_empty(),
                true,
                format!(
                    "{label} MCP config {}: wrapped {:?}{}",
                    wrap::mcp_config_path(scope, cwd).display(),
                    wrapped,
                    if plain.is_empty() {
                        String::new()
                    } else {
                        format!(", NOT wrapped {plain:?}")
                    }
                ),
            ),
            None => check(true, false, format!("{label} MCP config: none")),
        }
        let (hooked, results) = wrap::hooks_installed(scope, cwd);
        check(
            true,
            false,
            format!(
                "{label} PreToolUse hook: {}",
                if hooked { "installed" } else { "not installed" }
            ),
        );
        if hooked {
            check(
                results,
                true,
                if results {
                    format!("{label} result logging hooks: installed")
                } else {
                    format!(
                        "{label} result logging hooks: not installed, so built-in tool results are not \
                         logged (run `actward wrap claude` again to add them)"
                    )
                },
            );
        }
    }
    Ok(ok)
}
