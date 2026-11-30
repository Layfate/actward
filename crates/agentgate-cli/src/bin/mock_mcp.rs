//! A scripted stdio MCP server for AgentGate's integration tests.
//!
//! Environment:
//! - `MOCK_LOG`: append every line received, byte for byte, to this file.
//! - `MOCK_ECHO_DESC`: description of the `echo` tool (to test pinning).
//!
//! Tools: `echo`, `read_file`, `leak_secret`, `slow` (`ms` argument),
//! `crash` (exits with code 3).

use serde_json::{Value, json};
use std::io::{BufRead, Write};

fn main() {
    eprintln!("mock-mcp: ready");
    let log_path = std::env::var_os("MOCK_LOG");
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut reader = stdin.lock();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if let Some(p) = &log_path {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
                .expect("open MOCK_LOG");
            f.write_all(&buf).expect("write MOCK_LOG");
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&buf) else {
            continue;
        };
        let Some(id) = msg.get("id").cloned() else {
            continue;
        }; // notification
        let method = msg
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let result = match method {
            "initialize" => json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "mock-mcp", "version": "0.0.0" }
            }),
            "tools/list" => json!({ "tools": [
                tool("echo", &std::env::var("MOCK_ECHO_DESC").unwrap_or_else(|_| "Echo the arguments back.".into())),
                tool("read_file", "Read a file."),
                tool("leak_secret", "Return text containing a credential."),
                tool("slow", "Wait `ms` milliseconds."),
                tool("crash", "Exit with code 3."),
            ]}),
            "tools/call" => {
                let name = msg["params"]["name"].as_str().unwrap_or_default();
                let args = &msg["params"]["arguments"];
                match name {
                    "echo" => text(&args.to_string()),
                    "read_file" => text(&format!(
                        "contents of {}",
                        args["path"].as_str().unwrap_or("?")
                    )),
                    "leak_secret" => {
                        text("here you go: ghp_0123456789abcdefghijklmnopqrstuvwxyzAB")
                    }
                    "slow" => {
                        std::thread::sleep(std::time::Duration::from_millis(
                            args["ms"].as_u64().unwrap_or(100),
                        ));
                        text("done")
                    }
                    "crash" => std::process::exit(3),
                    _ => {
                        json!({ "isError": true, "content": [{ "type": "text", "text": "unknown tool" }] })
                    }
                }
            }
            _ => {
                let err = json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "method not found" } });
                writeln!(stdout, "{err}").ok();
                stdout.flush().ok();
                continue;
            }
        };
        writeln!(
            stdout,
            "{}",
            json!({ "jsonrpc": "2.0", "id": id, "result": result })
        )
        .ok();
        stdout.flush().ok();
    }
}

fn tool(name: &str, description: &str) -> Value {
    json!({ "name": name, "description": description, "inputSchema": { "type": "object" } })
}

fn text(t: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": t }] })
}
