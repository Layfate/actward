//! `agentgate run -- <command…>`: a transparent stdio proxy in front of one
//! MCP server.
//!
//! Rules this module keeps:
//! - Bytes it does not need to change are forwarded exactly as received.
//! - A line that is not JSON is forwarded, never dropped.
//! - Waiting for an approval never blocks other traffic.
//! - Failing to write the audit log never breaks the agent.

use crate::client::Client;
use agentgate_core::api::{ApprovalRequest, ApprovalStatus};
use agentgate_core::event::kind;
use agentgate_core::jsonrpc::{Message, classify, id_key, response_line};
use agentgate_core::mcp::{self, ToolDef};
use agentgate_core::pin::{self, hash_tool};
use agentgate_core::policy::{Call, Fallback, PolicyLoader, PolicySources, ToolChange};
use agentgate_core::redact::{redact_str, redact_value, redacted};
use agentgate_core::{Decision, Source};
use agentgate_store::{NewEvent, NewSession, Store, new_id};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

pub struct RunOptions {
    pub name: Option<String>,
    pub command: Vec<String>,
}

enum Inflight {
    ToolsList,
    ToolCall {
        tool: String,
        started: Instant,
        event_id: Option<i64>,
    },
}

enum Out {
    Line(Vec<u8>),
    Flush(oneshot::Sender<()>),
}

struct Proxy {
    server: String,
    session_id: String,
    cwd: String,
    /// Synchronous connection for session rows and pin lookups.
    store: Option<Mutex<Store>>,
    /// Background writer for audit events, off the request path.
    writer: Option<AuditWriter>,
    /// Tools whose definitions changed since pinning (cached briefly).
    gated: Mutex<GatedCache>,
    policy: Mutex<PolicyLoader>,
    inflight: Mutex<HashMap<String, Inflight>>,
    /// Calls waiting for approval; sending (or dropping) cancels the wait.
    held: Mutex<HashMap<String, oneshot::Sender<()>>>,
    to_agent: mpsc::UnboundedSender<Out>,
    to_server: mpsc::UnboundedSender<Option<Vec<u8>>>,
}

#[derive(Default)]
struct GatedCache {
    at: Option<Instant>,
    tools: std::collections::HashSet<String>,
}

enum WriteMsg {
    Event(Box<NewEvent>, Option<oneshot::Sender<i64>>),
    EndSession(Option<i32>),
    Shutdown,
}

/// Writes audit events on a dedicated thread, batching whatever has queued
/// up into one transaction. Keeps SQLite latency (fsyncs, checkpoints) out of
/// the agent's request path.
struct AuditWriter {
    tx: std::sync::mpsc::Sender<WriteMsg>,
    handle: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl AuditWriter {
    fn spawn(mut store: Store, session_id: String) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<WriteMsg>();
        let handle = std::thread::spawn(move || {
            let mut warned = false;
            loop {
                let Ok(first) = rx.recv() else { break };
                let mut batch = vec![first];
                while batch.len() < 512 {
                    match rx.try_recv() {
                        Ok(m) => batch.push(m),
                        Err(_) => break,
                    }
                }
                let mut events = Vec::new();
                let mut replies = Vec::new();
                let mut end = None;
                let mut stop = false;
                for m in batch {
                    match m {
                        WriteMsg::Event(e, reply) => {
                            events.push(*e);
                            replies.push(reply);
                        }
                        WriteMsg::EndSession(code) => end = Some(code),
                        WriteMsg::Shutdown => stop = true,
                    }
                }
                match store.insert_events(&events) {
                    Ok(ids) => {
                        for (id, reply) in ids.into_iter().zip(replies) {
                            if let Some(r) = reply {
                                let _ = r.send(id);
                            }
                        }
                    }
                    Err(err) if !warned => {
                        warned = true;
                        eprintln!("[agentgate] cannot write audit log: {err}");
                    }
                    Err(_) => {}
                }
                if let Some(code) = end {
                    let _ = store.end_session(&session_id, code);
                }
                if stop {
                    break;
                }
            }
        });
        Self {
            tx,
            handle: Mutex::new(Some(handle)),
        }
    }

    fn send(&self, e: NewEvent, reply: Option<oneshot::Sender<i64>>) {
        let _ = self.tx.send(WriteMsg::Event(Box::new(e), reply));
    }

    /// Flush everything queued, record the session end, and stop.
    fn finish(&self, exit_code: Option<i32>) {
        let _ = self.tx.send(WriteMsg::EndSession(exit_code));
        let _ = self.tx.send(WriteMsg::Shutdown);
        if let Some(h) = lock(&self.handle).take() {
            let _ = h.join();
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Derive a readable server name from its command line:
/// `npx -y @modelcontextprotocol/server-github` → `server-github`.
pub fn default_server_name(command: &[String]) -> String {
    let base = |s: &str| -> String {
        let s = s.trim_end_matches(['/', '\\']);
        let last = s.rsplit(['/', '\\']).next().unwrap_or(s);
        let last = last.split('@').find(|p| !p.is_empty()).unwrap_or(last);
        let last = last
            .strip_suffix(".exe")
            .or_else(|| last.strip_suffix(".cmd"))
            .unwrap_or(last);
        last.strip_suffix(".js")
            .or_else(|| last.strip_suffix(".py"))
            .unwrap_or(last)
            .to_owned()
    };
    let Some(program) = command.first() else {
        return "mcp".into();
    };
    let prog = base(program).to_lowercase();
    const LAUNCHERS: &[&str] = &[
        "npx", "pnpx", "bunx", "uvx", "uv", "node", "python", "python3", "py", "deno", "bun",
        "docker", "pipx",
    ];
    if LAUNCHERS.contains(&prog.as_str()) {
        let skip = ["run", "-y", "--yes", "-m", "--from", "-i", "--rm", "tool"];
        if let Some(arg) = command[1..]
            .iter()
            .find(|a| !a.starts_with('-') && !skip.contains(&a.as_str()))
        {
            return base(arg);
        }
    }
    base(program)
}

pub async fn run(opts: RunOptions) -> Result<i32> {
    anyhow::ensure!(
        !opts.command.is_empty(),
        "usage: agentgate run [--name NAME] -- <command> [args…]"
    );
    crate::platform::tie_children_to_this_process();

    let cwd = std::env::current_dir().context("cannot read current directory")?;
    let server = opts
        .name
        .clone()
        .unwrap_or_else(|| default_server_name(&opts.command));

    // An invalid policy is a hard error: failing closed and loudly beats
    // silently proxying with no policy at all.
    let loader = PolicyLoader::new(PolicySources::for_cwd(&cwd)).map_err(|e| {
        anyhow::anyhow!("AgentGate: {e}\nFix the policy file or run `agentgate policy check`.")
    })?;
    let settings = loader_settings(&loader);

    let store = match Store::open(&agentgate_core::paths::db_path()) {
        Ok(s) => Some(s),
        Err(e) => {
            eprintln!("[agentgate] audit log unavailable, continuing without it: {e}");
            None
        }
    };
    let session_id = new_id();
    let command_line = redact_str(&opts.command.join(" ")).0.into_owned();
    if let Some(s) = &store {
        let _ = s.insert_session(&NewSession {
            id: session_id.clone(),
            source: Source::Mcp.as_str().into(),
            server_name: Some(server.clone()),
            agent: None,
            agent_session_id: None,
            cwd: Some(cwd.to_string_lossy().into_owned()),
            command: Some(command_line.clone()),
        });
    }

    let program = resolve_program(&opts.command[0]);
    let mut child = Command::new(&program)
        .args(&opts.command[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("cannot start MCP server `{}`", opts.command[0]))?;

    let mut child_stdin = child.stdin.take().expect("piped stdin");
    let child_stdout = child.stdout.take().expect("piped stdout");

    let (to_agent, mut agent_rx) = mpsc::unbounded_channel::<Out>();
    let (to_server, mut server_rx) = mpsc::unbounded_channel::<Option<Vec<u8>>>();

    let writer = Store::open(&agentgate_core::paths::db_path())
        .ok()
        .filter(|_| store.is_some())
        .map(|s| AuditWriter::spawn(s, session_id.clone()));
    let proxy = Arc::new(Proxy {
        server,
        session_id,
        cwd: cwd.to_string_lossy().into_owned(),
        writer,
        store: store.map(Mutex::new),
        gated: Mutex::new(GatedCache::default()),
        policy: Mutex::new(loader),
        inflight: Mutex::new(HashMap::new()),
        held: Mutex::new(HashMap::new()),
        to_agent,
        to_server,
    });
    proxy.log(NewEvent {
        kind: kind::SERVER_START.into(),
        payload: json!({ "command": command_line, "pid": child.id(), "settings": settings }),
        ..Default::default()
    });

    // Writer: everything to the agent goes through one task, so lines from
    // different sources never interleave.
    let agent_writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(out) = agent_rx.recv().await {
            match out {
                Out::Line(bytes) => {
                    if stdout.write_all(&bytes).await.is_err() || stdout.flush().await.is_err() {
                        break;
                    }
                }
                Out::Flush(done) => {
                    let _ = stdout.flush().await;
                    let _ = done.send(());
                }
            }
        }
    });

    // Writer: everything to the server. `None` closes its stdin.
    tokio::spawn(async move {
        while let Some(msg) = server_rx.recv().await {
            match msg {
                Some(bytes) => {
                    if child_stdin.write_all(&bytes).await.is_err()
                        || child_stdin.flush().await.is_err()
                    {
                        break;
                    }
                }
                None => break,
            }
        }
        drop(child_stdin);
    });

    // Agent → server.
    let (eof_tx, eof_rx) = oneshot::channel::<()>();
    {
        let proxy = proxy.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::with_capacity(64 * 1024, tokio::io::stdin());
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => proxy.clone().on_agent_line(std::mem::take(&mut buf)),
                }
            }
            let _ = proxy.to_server.send(None);
            let _ = eof_tx.send(());
        });
    }

    // Server → agent.
    let server_reader = {
        let proxy = proxy.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::with_capacity(64 * 1024, child_stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => proxy.on_server_line(std::mem::take(&mut buf)),
                }
            }
        })
    };

    // Exit when the server exits, or 5 s after the agent hangs up.
    let shutdown = async {
        let _ = eof_rx.await;
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    };
    let waited = tokio::select! {
        status = child.wait() => Some(status),
        _ = shutdown => None,
    };
    let status = match waited {
        Some(s) => s?,
        None => {
            let _ = child.start_kill();
            child.wait().await?
        }
    };
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), server_reader).await;
    let (done_tx, done_rx) = oneshot::channel();
    let _ = proxy.to_agent.send(Out::Flush(done_tx));
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), done_rx).await;
    drop(agent_writer);

    let code = status.code().unwrap_or(1);
    proxy.log(NewEvent {
        kind: kind::SERVER_EXIT.into(),
        is_error: code != 0,
        payload: json!({ "exit_code": status.code() }),
        ..Default::default()
    });
    if let Some(w) = &proxy.writer {
        w.finish(status.code());
    }
    Ok(code)
}

fn loader_settings(loader: &PolicyLoader) -> Value {
    match loader.sources().load() {
        Ok(p) => json!(p.settings),
        Err(_) => Value::Null,
    }
}

/// Find the program on PATH honouring PATHEXT, so `npx` finds `npx.cmd` on
/// Windows. Rust's `Command` only appends `.exe` by itself.
fn resolve_program(program: &str) -> std::path::PathBuf {
    which::which(program).unwrap_or_else(|_| program.into())
}

impl Proxy {
    fn fill(&self, mut e: NewEvent) -> NewEvent {
        e.session_id = self.session_id.clone();
        e.source.get_or_insert_with(|| Source::Mcp.as_str().into());
        e.server_name.get_or_insert_with(|| self.server.clone());
        e
    }

    /// Queue an audit event without waiting.
    fn log(&self, e: NewEvent) {
        if let Some(w) = &self.writer {
            w.send(self.fill(e), None);
        }
    }

    /// Queue an audit event and wait for its id (used when an approval must
    /// reference the call).
    async fn log_wait(&self, e: NewEvent) -> Option<i64> {
        let w = self.writer.as_ref()?;
        let (tx, rx) = oneshot::channel();
        w.send(self.fill(e), Some(tx));
        rx.await.ok()
    }

    fn send_agent(&self, bytes: Vec<u8>) {
        let _ = self.to_agent.send(Out::Line(bytes));
    }

    fn send_server(&self, bytes: Vec<u8>) {
        let _ = self.to_server.send(Some(bytes));
    }

    // -- agent → server --------------------------------------------------------

    fn on_agent_line(self: Arc<Self>, line: Vec<u8>) {
        match classify(&line) {
            None => {
                if !line.iter().all(u8::is_ascii_whitespace) {
                    self.log(NewEvent {
                        kind: kind::MALFORMED.into(),
                        payload: json!({ "direction": "agent_to_server", "preview": preview(&line) }),
                        ..Default::default()
                    });
                }
                self.send_server(line);
            }
            Some(Message::Request { id, method, params }) if method == mcp::METHOD_TOOLS_CALL => {
                self.on_tool_call(line, id, params);
            }
            Some(Message::Request { id, method, .. }) if method == mcp::METHOD_TOOLS_LIST => {
                lock(&self.inflight).insert(id_key(&id), Inflight::ToolsList);
                self.send_server(line);
            }
            Some(Message::Notification { method, params }) if method == mcp::NOTIFY_CANCELLED => {
                if let Some(id) = mcp::cancelled_request_id(params.as_ref()) {
                    if let Some(cancel) = lock(&self.held).remove(&id_key(&id)) {
                        let _ = cancel.send(());
                        self.log(NewEvent {
                            kind: kind::APPROVAL.into(),
                            request_id: Some(id_key(&id)),
                            payload: json!({ "status": "cancelled", "by": "agent" }),
                            ..Default::default()
                        });
                    }
                }
                self.send_server(line);
            }
            Some(Message::Batch(items)) => self.on_batch(line, items),
            Some(_) => self.send_server(line),
        }
    }

    /// JSON-RPC batches are rare (removed from MCP in 2025-06). Batches
    /// without tool calls pass through; tool calls inside a batch are refused
    /// rather than slipping past policy.
    fn on_batch(self: Arc<Self>, line: Vec<u8>, items: Vec<Message>) {
        let has_call = items.iter().any(
            |m| matches!(m, Message::Request { method, .. } if method == mcp::METHOD_TOOLS_CALL),
        );
        if !has_call {
            self.send_server(line);
            return;
        }
        let responses: Vec<Value> = items
            .iter()
            .filter_map(|m| match m {
                Message::Request { id, .. } => Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": mcp::blocked_result("Blocked by AgentGate: tool calls inside JSON-RPC batches are not supported. Send them one at a time."),
                })),
                _ => None,
            })
            .collect();
        self.log(NewEvent {
            kind: kind::TOOL_CALL.into(),
            decision: Some(Decision::Deny.as_str().into()),
            rule_ids: vec!["batch".into()],
            payload: json!({ "reason": "tool calls in a JSON-RPC batch", "count": items.len() }),
            ..Default::default()
        });
        let mut out = serde_json::to_vec(&responses).unwrap_or_default();
        out.push(b'\n');
        self.send_agent(out);
    }

    fn on_tool_call(self: Arc<Self>, line: Vec<u8>, id: Value, params: Option<Value>) {
        let Some(call) = mcp::parse_tool_call(params.as_ref()) else {
            // Not a well-formed call: the server will reject it itself.
            self.send_server(line);
            return;
        };

        let (policy, reload_err) = lock(&self.policy).get();
        if let Some(e) = reload_err {
            eprintln!("[agentgate] policy reload failed, keeping the previous policy: {e}");
            self.log(NewEvent {
                kind: kind::ERROR.into(),
                is_error: true,
                payload: json!({ "error": e.to_string() }),
                ..Default::default()
            });
        }
        let eval = policy.evaluate(&Call {
            source: Source::Mcp,
            server: Some(&self.server),
            tool: &call.name,
            args: &call.arguments,
        });
        let settings = policy.settings.clone();

        let mut decision = eval.decision;
        let mut rule_ids = eval.rule_ids.clone();
        let mut reason = eval.reason.clone();
        let pin_changed = self.tool_changed(&call.name);
        if pin_changed {
            rule_ids.push("pin:changed".into());
            let escalate = match settings.on_tool_change {
                ToolChange::Warn => None,
                ToolChange::Ask => Some(Decision::Ask),
                ToolChange::Deny => Some(Decision::Deny),
            };
            if let Some(d) = escalate {
                if d > decision {
                    decision = d;
                    reason = Some(format!(
                        "The definition of `{}` changed since it was pinned. Review and accept it in the AgentGate dashboard.",
                        call.name
                    ));
                    // Put the pin first so it is reported as the deciding rule.
                    rule_ids.retain(|r| r != "pin:changed");
                    rule_ids.insert(0, "pin:changed".into());
                }
            }
        }
        let deciding = if decision != eval.decision {
            "pin:changed".to_owned()
        } else {
            eval.deciding_rule().to_owned()
        };

        let shown_args = redacted(&call.arguments);
        let key = id_key(&id);
        let call_event = NewEvent {
            kind: kind::TOOL_CALL.into(),
            request_id: Some(key.clone()),
            tool: Some(call.name.clone()),
            decision: Some(decision.as_str().into()),
            rule_ids: rule_ids.clone(),
            payload: json!({
                "arguments": shown_args,
                "reason": reason,
                "defaulted": eval.defaulted,
                "granted_by": eval.granted_by,
                "pin_changed": pin_changed,
            }),
            ..Default::default()
        };

        match decision {
            Decision::Allow => {
                self.log(call_event);
                self.forward_call(key, line, call.name, None);
            }
            Decision::Deny => {
                self.log(call_event);
                let text = format!(
                    "Blocked by AgentGate policy (rule: {deciding}).{} If this is needed, ask the user to allow it.",
                    reason
                        .as_deref()
                        .map(|r| format!(" {r}."))
                        .unwrap_or_default()
                );
                self.send_agent(response_line(&id, mcp::blocked_result(&text)));
            }
            Decision::Ask => {
                let mut req = ApprovalRequest {
                    session_id: self.session_id.clone(),
                    event_id: None,
                    source: Source::Mcp,
                    server: Some(self.server.clone()),
                    tool: call.name.clone(),
                    args: shown_args,
                    rule_ids,
                    reason,
                    cwd: Some(self.cwd.clone()),
                    timeout_secs: settings.ask_timeout_secs,
                };
                let proxy = self.clone();
                let key2 = key.clone();
                // Register before spawning so a fast answer cannot race the
                // registration.
                let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
                lock(&self.held).insert(key, cancel_tx);
                tokio::spawn(async move {
                    let event_id = proxy.log_wait(call_event).await;
                    req.event_id = event_id;
                    // Dropping the ask future on cancel closes the connection,
                    // which makes the daemon cancel the dashboard prompt.
                    let (approved, status, detail) = tokio::select! {
                        r = ask(&req, settings.daemon_port, settings.fallback) => r,
                        _ = cancel_rx => return,
                    };
                    if lock(&proxy.held).remove(&key2).is_none() {
                        return;
                    }
                    // "Approve and remember" writes a grant; pick it up now.
                    lock(&proxy.policy).invalidate();
                    proxy.log(NewEvent {
                        kind: kind::APPROVAL.into(),
                        request_id: Some(key2.clone()),
                        tool: Some(req.tool.clone()),
                        decision: Some(if approved { "allow" } else { "deny" }.into()),
                        rule_ids: req.rule_ids.clone(),
                        payload: json!({ "status": status, "detail": detail, "event_id": event_id }),
                        ..Default::default()
                    });
                    if approved {
                        proxy.forward_call(key2, line, call.name, event_id);
                    } else {
                        let text = match status {
                            "denied" => {
                                format!("Denied by the user in AgentGate (rule: {deciding}).")
                            }
                            "timeout" => format!(
                                "Not approved within {}s, so AgentGate denied it (rule: {deciding}).",
                                req.timeout_secs
                            ),
                            _ => format!(
                                "Blocked by AgentGate (rule: {deciding}): approval needed but the dashboard is not running. Ask the user to run `agentgate serve`."
                            ),
                        };
                        proxy.send_agent(response_line(&id, mcp::blocked_result(&text)));
                    }
                });
            }
        }
    }

    fn forward_call(&self, key: String, line: Vec<u8>, tool: String, event_id: Option<i64>) {
        lock(&self.inflight).insert(
            key,
            Inflight::ToolCall {
                tool,
                started: Instant::now(),
                event_id,
            },
        );
        self.send_server(line);
    }

    /// Has this tool's definition changed (or appeared) since it was pinned?
    /// Cached for a second so the hot path does not query SQLite per call,
    /// while an "accept" in the dashboard still takes effect quickly.
    fn tool_changed(&self, tool: &str) -> bool {
        let mut cache = lock(&self.gated);
        if cache
            .at
            .is_none_or(|t| t.elapsed() > std::time::Duration::from_secs(1))
        {
            cache.tools = self.compute_gated();
            cache.at = Some(Instant::now());
        }
        cache.tools.contains(tool)
    }

    fn compute_gated(&self) -> std::collections::HashSet<String> {
        let Some(store) = &self.store else {
            return Default::default();
        };
        let store = lock(store);
        let (Ok(pins), Ok(seen)) = (store.pins(&self.server), store.seen(&self.server)) else {
            return Default::default();
        };
        if pins.is_empty() {
            return Default::default();
        }
        pin::diff(&pins, &seen).gated().cloned().collect()
    }

    // -- server → agent --------------------------------------------------------

    fn on_server_line(&self, line: Vec<u8>) {
        let Some(Message::Response { id, result, error }) = classify(&line) else {
            self.send_agent(line);
            return;
        };
        let Some(inflight) = lock(&self.inflight).remove(&id_key(&id)) else {
            self.send_agent(line);
            return;
        };
        match inflight {
            Inflight::ToolsList => {
                if let Some(result) = &result {
                    self.on_tools_list(result);
                }
                self.send_agent(line);
            }
            Inflight::ToolCall {
                tool,
                started,
                event_id,
            } => {
                let settings_redact = lock(&self.policy).get().0.settings.redact_results;
                let is_error = error.is_some() || result.as_ref().is_some_and(mcp::result_is_error);
                let mut logged =
                    json!({ "result": result, "error": error, "call_event_id": event_id });
                let secrets = redact_value(&mut logged);
                self.log(NewEvent {
                    kind: kind::TOOL_RESULT.into(),
                    request_id: Some(id_key(&id)),
                    tool: Some(tool),
                    duration_ms: Some(started.elapsed().as_millis() as i64),
                    is_error,
                    payload: if secrets > 0 {
                        let mut p = logged;
                        p["redactions"] = json!(secrets);
                        p
                    } else {
                        logged
                    },
                    ..Default::default()
                });
                if settings_redact && secrets > 0 {
                    self.send_agent(redact_line(&line).unwrap_or(line));
                } else {
                    self.send_agent(line);
                }
            }
        }
    }

    fn on_tools_list(&self, result: &Value) {
        let tools: Vec<ToolDef> = mcp::parse_tools_list(result);
        lock(&self.gated).at = None;
        let Some(store) = &self.store else { return };
        let rows: Vec<(String, String, Value)> = tools
            .iter()
            .map(|t| (t.name.clone(), hash_tool(t), t.to_json()))
            .collect();
        let outcome = {
            let mut store = lock(store);
            if store.set_seen(&self.server, &rows).is_err() {
                return;
            }
            if store.has_pins(&self.server).unwrap_or(false) {
                let d = pin::diff(
                    &store.pins(&self.server).unwrap_or_default(),
                    &store.seen(&self.server).unwrap_or_default(),
                );
                if d.is_empty() {
                    None
                } else {
                    Some((
                        kind::TOOLS_CHANGED,
                        json!({ "diff": d, "count": rows.len() }),
                    ))
                }
            } else {
                let n = store.accept_seen(&self.server).unwrap_or(0);
                Some((
                    kind::TOOLS_PINNED,
                    json!({ "count": n, "tools": rows.iter().map(|r| &r.0).collect::<Vec<_>>() }),
                ))
            }
        };
        match outcome {
            Some((k, payload)) => {
                if k == kind::TOOLS_CHANGED {
                    eprintln!(
                        "[agentgate] tools of `{}` changed since they were pinned; review them in the dashboard",
                        self.server
                    );
                }
                self.log(NewEvent {
                    kind: k.into(),
                    is_error: k == kind::TOOLS_CHANGED,
                    payload,
                    ..Default::default()
                });
            }
            None => {
                self.log(NewEvent {
                    kind: kind::TOOLS_LIST.into(),
                    payload: json!({ "count": rows.len() }),
                    ..Default::default()
                });
            }
        }
    }
}

/// Ask the daemon. Returns (approved, status, detail).
async fn ask(
    req: &ApprovalRequest,
    port: u16,
    fallback: Fallback,
) -> (bool, &'static str, Option<String>) {
    let port = crate::daemon_port(port);
    let fallback_ok = fallback == Fallback::Allow;
    let Some(client) = Client::discover(port) else {
        return (
            fallback_ok,
            "unreachable",
            Some("no daemon token; run `agentgate serve`".into()),
        );
    };
    match client.request_approval(req).await {
        Ok(o) => match o.status {
            ApprovalStatus::Approved => (true, "approved", None),
            ApprovalStatus::Denied => (false, "denied", None),
            ApprovalStatus::Timeout => (false, "timeout", None),
            ApprovalStatus::Cancelled | ApprovalStatus::Pending => (false, "cancelled", None),
        },
        Err(e) => (fallback_ok, "unreachable", Some(e.to_string())),
    }
}

/// Re-serialise a response with secrets in `result` redacted.
fn redact_line(line: &[u8]) -> Option<Vec<u8>> {
    let mut v: Value = serde_json::from_slice(line).ok()?;
    redact_value(v.get_mut("result")?);
    let mut out = serde_json::to_vec(&v).ok()?;
    out.push(b'\n');
    Some(out)
}

fn preview(line: &[u8]) -> String {
    let s = String::from_utf8_lossy(&line[..line.len().min(512)]);
    redact_str(&s).0.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn derives_server_names() {
        assert_eq!(
            default_server_name(&cmd(&["npx", "-y", "@modelcontextprotocol/server-github"])),
            "server-github"
        );
        assert_eq!(
            default_server_name(&cmd(&["npx", "-y", "@playwright/mcp@latest"])),
            "mcp"
        );
        assert_eq!(
            default_server_name(&cmd(&["uvx", "mcp-server-git", "--repository", "."])),
            "mcp-server-git"
        );
        assert_eq!(
            default_server_name(&cmd(&["node", "C:\\tools\\my-server\\index.js"])),
            "index"
        );
        assert_eq!(
            default_server_name(&cmd(&["C:\\bin\\godot-mcp.exe"])),
            "godot-mcp"
        );
        assert_eq!(
            default_server_name(&cmd(&["python", "-m", "weather_server"])),
            "weather_server"
        );
    }
}
