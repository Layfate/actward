//! Shared helpers for the integration tests.
#![allow(dead_code)]

use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

pub fn agentgate() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_agentgate"))
}

pub fn mock_mcp() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_agentgate-mock-mcp"))
}

/// A throwaway directory with an AgentGate home and a project.
pub struct Sandbox {
    pub root: PathBuf,
}

impl Sandbox {
    pub fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "agentgate-it-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::create_dir_all(root.join("project/.agentgate")).unwrap();
        Self { root }
    }

    pub fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    pub fn project(&self) -> PathBuf {
        self.root.join("project")
    }

    pub fn db(&self) -> PathBuf {
        self.home().join("audit.db")
    }

    pub fn mock_log(&self) -> PathBuf {
        self.root.join("mock.log")
    }

    pub fn user_policy(&self, yaml: &str) {
        std::fs::write(self.home().join("policy.yaml"), yaml).unwrap();
    }

    pub fn project_policy(&self, yaml: &str) {
        std::fs::write(self.project().join(".agentgate/policy.yaml"), yaml).unwrap();
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(agentgate());
        c.args(args)
            .current_dir(self.project())
            .env("AGENTGATE_HOME", self.home())
            // Never talk to a real daemon on the developer's machine.
            .env("AGENTGATE_PORT", "1")
            .env("MOCK_LOG", self.mock_log());
        c
    }

    pub fn proxy(&self, extra_env: &[(&str, &str)]) -> Proxy {
        let mut c = self.command(&["run", "--name", "mock", "--", mock_mcp().to_str().unwrap()]);
        for (k, v) in extra_env {
            c.env(k, v);
        }
        Proxy::spawn(c)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub struct Proxy {
    pub child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl Proxy {
    pub fn spawn(mut c: Command) -> Self {
        let mut child = c
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                eprintln!("  [proxy stderr] {line}");
            }
        });
        let stdin = child.stdin.take();
        Self {
            child,
            stdin,
            lines: rx,
        }
    }

    pub fn send_raw(&mut self, raw: &str) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        stdin.write_all(raw.as_bytes()).unwrap();
        stdin.flush().unwrap();
    }

    pub fn send(&mut self, v: Value) {
        self.send_raw(&format!("{v}\n"));
    }

    pub fn recv(&mut self) -> Value {
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(15))
            .expect("no response from proxy within 15s");
        serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("proxy sent invalid JSON ({e}): {line}"))
    }

    pub fn recv_raw(&mut self) -> String {
        self.lines
            .recv_timeout(Duration::from_secs(15))
            .expect("no response from proxy within 15s")
    }

    /// Send a request and wait for the response with the same id.
    pub fn call(&mut self, id: i64, method: &str, params: Value) -> Value {
        self.send(
            serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
        );
        loop {
            let v = self.recv();
            if v["id"] == serde_json::json!(id) {
                return v;
            }
        }
    }

    pub fn tool(&mut self, id: i64, name: &str, args: Value) -> Value {
        self.call(
            id,
            "tools/call",
            serde_json::json!({ "name": name, "arguments": args }),
        )
    }

    pub fn handshake(&mut self) {
        let init = self.call(
            1,
            "initialize",
            serde_json::json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } }),
        );
        assert_eq!(init["result"]["serverInfo"]["name"], "mock-mcp");
        self.send(serde_json::json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        let list = self.call(2, "tools/list", serde_json::json!({}));
        assert!(list["result"]["tools"].as_array().unwrap().len() >= 4);
    }

    /// Close stdin and wait for the proxy to exit.
    pub fn finish(mut self) -> i32 {
        drop(self.stdin.take());
        wait_with_timeout(&mut self.child, Duration::from_secs(15))
    }
}

pub fn wait_with_timeout(child: &mut Child, timeout: Duration) -> i32 {
    let start = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code().unwrap_or(-1);
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            panic!("process did not exit within {timeout:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn text_of(response: &Value) -> String {
    response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

pub fn is_blocked(response: &Value) -> bool {
    response["result"]["isError"] == serde_json::json!(true)
}

/// Read every event of a kind from the audit log.
pub fn events(db: &Path, kind: &str) -> Vec<agentgate_store::EventRow> {
    let store = agentgate_store::Store::open(db).unwrap();
    let mut rows = store.recent_events(10_000, None).unwrap();
    rows.reverse();
    rows.into_iter().filter(|r| r.kind == kind).collect()
}
