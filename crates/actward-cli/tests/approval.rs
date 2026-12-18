//! The full approval loop: proxy → daemon → "dashboard" (HTTP) → proxy.

mod common;

use common::*;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::Stdio;
use std::time::{Duration, Instant};

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Daemon {
    child: std::process::Child,
    port: u16,
    token: String,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_daemon(sb: &Sandbox) -> Daemon {
    let port = free_port();
    let child = sb
        .command(&["serve", "--port", &port.to_string()])
        .env("ACTWARD_PORT", port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    loop {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "daemon did not start"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let token = std::fs::read_to_string(sb.home().join("token"))
        .unwrap()
        .trim()
        .to_owned();
    Daemon { child, port, token }
}

fn http(d: &Daemon, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let mut s = TcpStream::connect(("127.0.0.1", d.port)).unwrap();
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        d.port,
        d.token,
        body.len()
    )
    .unwrap();
    let mut raw = String::new();
    s.read_to_string(&mut raw).unwrap();
    let status = raw.split_whitespace().nth(1).unwrap().parse().unwrap();
    let body = raw.split_once("\r\n\r\n").map(|x| x.1).unwrap_or("");
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

fn wait_pending(d: &Daemon) -> Value {
    let start = Instant::now();
    loop {
        let (_, v) = http(d, "GET", "/api/approvals?status=pending", None);
        if let Some(first) = v.as_array().and_then(|a| a.first()) {
            return first.clone();
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no pending approval appeared"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

const POLICY: &str = "settings: { ask_timeout_secs: 20 }\nrules:\n  - id: ask-echo\n    decision: ask\n    reason: echo needs a human\n    match: { tool: echo }\n";

#[test]
fn approve_deny_and_remember() {
    let sb = Sandbox::new("approval");
    sb.user_policy(POLICY);
    let d = start_daemon(&sb);
    let mut p = {
        let mut c = sb.command(&["run", "--name", "mock", "--", mock_mcp().to_str().unwrap()]);
        c.env("ACTWARD_PORT", d.port.to_string());
        Proxy::spawn(c)
    };
    p.handshake();

    // 1. Approve.
    p.send(json!({"jsonrpc":"2.0","id":40,"method":"tools/call","params":{"name":"echo","arguments":{"n":1}}}));
    let pending = wait_pending(&d);
    assert_eq!(pending["tool"], "echo");
    assert_eq!(pending["server_name"], "mock");
    assert_eq!(pending["rule_ids"], json!(["ask-echo"]));
    let id = pending["id"].as_str().unwrap();
    let (status, _) = http(
        &d,
        "POST",
        &format!("/api/approvals/{id}"),
        Some(json!({"approve": true})),
    );
    assert_eq!(status, 200);
    let r = p.recv();
    assert_eq!(r["id"], json!(40));
    assert_eq!(text_of(&r), "{\"n\":1}");

    // 2. Deny.
    p.send(json!({"jsonrpc":"2.0","id":41,"method":"tools/call","params":{"name":"echo","arguments":{"n":2}}}));
    let id = wait_pending(&d)["id"].as_str().unwrap().to_owned();
    http(
        &d,
        "POST",
        &format!("/api/approvals/{id}"),
        Some(json!({"approve": false})),
    );
    let r = p.recv();
    assert!(is_blocked(&r));
    assert!(text_of(&r).contains("Denied by the user"), "{r}");

    // 3. Approve and remember: the next identical call needs no approval.
    p.send(json!({"jsonrpc":"2.0","id":42,"method":"tools/call","params":{"name":"echo","arguments":{"n":3}}}));
    let id = wait_pending(&d)["id"].as_str().unwrap().to_owned();
    let (_, outcome) = http(
        &d,
        "POST",
        &format!("/api/approvals/{id}"),
        Some(json!({"approve": true, "remember": true})),
    );
    assert_eq!(outcome["remembered"], json!(true));
    assert!(!is_blocked(&p.recv()));
    let r = p.tool(43, "echo", json!({"n": 4}));
    assert_eq!(
        text_of(&r),
        "{\"n\":4}",
        "grant applies without a new prompt"
    );

    // The grant lives in the Actward home, not in the project.
    let grants: Vec<_> = std::fs::read_dir(sb.home().join("grants"))
        .unwrap()
        .collect();
    assert_eq!(grants.len(), 1);
    assert!(!sb.project().join(".actward/policy.yaml").exists());

    // 4. The grant is listed by the CLI and the dashboard, and revoking it
    // makes the next identical call ask again.
    // Use the project path the proxy recorded, as the dashboard does: on
    // macOS the temp dir is a symlink (/var → /private/var), so the path the
    // test built differs from the proxy's working directory.
    let (_, view) = http(&d, "GET", "/api/policy", None);
    let cwd = view["projects"][0]
        .as_str()
        .expect("the proxy session's project is known")
        .replace('\\', "/")
        .replace(' ', "%20");
    let (_, view) = http(&d, "GET", &format!("/api/policy?cwd={cwd}"), None);
    let grant_id = view["grants"][0]["id"].as_str().unwrap().to_owned();
    let listed = sb.command(&["grants"]).output().unwrap();
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains(&grant_id),
        "{}",
        String::from_utf8_lossy(&listed.stdout)
    );
    let (status, _) = http(
        &d,
        "DELETE",
        &format!("/api/policy/grants/{grant_id}?cwd={cwd}"),
        None,
    );
    assert_eq!(status, 200);
    let (status, _) = http(
        &d,
        "DELETE",
        &format!("/api/policy/grants/{grant_id}?cwd={cwd}"),
        None,
    );
    assert_eq!(status, 404, "already revoked");
    // Running proxies look at policy files at most every 250 ms.
    std::thread::sleep(Duration::from_millis(400));
    p.send(json!({"jsonrpc":"2.0","id":44,"method":"tools/call","params":{"name":"echo","arguments":{"n":5}}}));
    let id = wait_pending(&d)["id"].as_str().unwrap().to_owned();
    http(
        &d,
        "POST",
        &format!("/api/approvals/{id}"),
        Some(json!({"approve": true})),
    );
    assert_eq!(text_of(&p.recv()), "{\"n\":5}");

    p.finish();
    let approvals = events(&sb.db(), "approval");
    let statuses: Vec<&str> = approvals
        .iter()
        .map(|a| a.payload["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["approved", "denied", "approved", "approved"]);
}

#[test]
fn agent_cancel_withdraws_the_prompt() {
    let sb = Sandbox::new("approval-cancel");
    sb.user_policy(POLICY);
    let d = start_daemon(&sb);
    let mut p = {
        let mut c = sb.command(&["run", "--name", "mock", "--", mock_mcp().to_str().unwrap()]);
        c.env("ACTWARD_PORT", d.port.to_string());
        Proxy::spawn(c)
    };
    p.handshake();
    p.send(json!({"jsonrpc":"2.0","id":50,"method":"tools/call","params":{"name":"echo","arguments":{}}}));
    wait_pending(&d);
    p.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":50,"reason":"user pressed esc"}}));

    let start = Instant::now();
    loop {
        let (_, v) = http(&d, "GET", "/api/approvals?status=pending", None);
        if v.as_array().is_some_and(|a| a.is_empty()) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "prompt was not withdrawn"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let (_, cancelled) = http(&d, "GET", "/api/approvals?status=cancelled", None);
    assert_eq!(cancelled.as_array().unwrap().len(), 1);
    // The proxy still works.
    p.send(json!({"jsonrpc":"2.0","id":51,"method":"tools/call","params":{"name":"read_file","arguments":{"path":"a"}}}));
    assert_eq!(text_of(&p.recv()), "contents of a");
    p.finish();
}

#[test]
fn live_stream_requires_token_and_sends_hello() {
    let sb = Sandbox::new("stream");
    let d = start_daemon(&sb);
    let mut s = TcpStream::connect(("127.0.0.1", d.port)).unwrap();
    write!(
        s,
        "GET /api/stream?token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        d.token, d.port
    )
    .unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut buf = [0u8; 4096];
    let mut got = String::new();
    while !got.contains("event: hello") {
        let n = s.read(&mut buf).unwrap();
        assert!(n > 0);
        got.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
    assert!(got.starts_with("HTTP/1.1 200"));
    assert!(
        got.to_lowercase()
            .contains("content-type: text/event-stream")
    );

    let (status, _) = {
        let mut s = TcpStream::connect(("127.0.0.1", d.port)).unwrap();
        write!(
            s,
            "GET /api/stream HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            d.port
        )
        .unwrap();
        let mut raw = String::new();
        s.read_to_string(&mut raw).unwrap();
        (raw.split_whitespace().nth(1).unwrap().to_owned(), ())
    };
    assert_eq!(status, "401");
}
