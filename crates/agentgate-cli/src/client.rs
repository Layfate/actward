//! A tiny async HTTP/1.1 client for talking to the local daemon.
//!
//! It only ever talks to 127.0.0.1, so it skips TLS, redirects and pooling.
//! Using a raw async socket means that when a held call is cancelled, the
//! future is dropped, the connection closes, and the daemon immediately
//! cancels the pending approval in the dashboard.

use agentgate_core::api::{ApprovalOutcome, ApprovalRequest, Health};
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Debug, Clone)]
pub struct Client {
    pub port: u16,
    token: String,
}

impl Client {
    /// A client for the daemon, if a token exists. The daemon may still be
    /// down; calls then fail fast with a connection error.
    pub fn discover(port: u16) -> Option<Self> {
        let token = std::fs::read_to_string(agentgate_core::paths::token_path()).ok()?;
        let token = token.trim().to_owned();
        (!token.is_empty()).then_some(Self { port, token })
    }

    pub async fn health(&self) -> Result<Health> {
        self.call::<(), Health>("GET", "/api/health", None, Duration::from_secs(2))
            .await
    }

    /// Long-polls until the call is decided. The timeout is a little longer
    /// than the approval's own, so the daemon's answer normally arrives first.
    pub async fn request_approval(&self, req: &ApprovalRequest) -> Result<ApprovalOutcome> {
        let wait = Duration::from_secs(req.timeout_secs + 10);
        self.call("POST", "/api/approvals", Some(req), wait).await
    }

    async fn call<B: Serialize, T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<&B>,
        timeout: Duration,
    ) -> Result<T> {
        tokio::time::timeout(timeout, self.call_inner(method, path, body))
            .await
            .map_err(|_| anyhow!("daemon did not answer within {}s", timeout.as_secs()))?
    }

    async fn call_inner<B: Serialize, T: DeserializeOwned>(
        &self,
        method: &str,
        path: &str,
        body: Option<&B>,
    ) -> Result<T> {
        let mut stream = tokio::time::timeout(
            Duration::from_secs(2),
            TcpStream::connect(("127.0.0.1", self.port)),
        )
        .await
        .map_err(|_| anyhow!("timed out connecting to the daemon"))?
        .with_context(|| format!("daemon not reachable on 127.0.0.1:{}", self.port))?;
        let body = match body {
            Some(b) => serde_json::to_vec(b)?,
            None => Vec::new(),
        };
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\
             Content-Type: application/json\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n",
            port = self.port,
            token = self.token,
            len = body.len()
        );
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(&body).await?;
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await?;
        let (status, body) = parse_response(&raw)?;
        if !(200..300).contains(&status) {
            bail!(
                "daemon returned HTTP {status}: {}",
                String::from_utf8_lossy(&body)
            );
        }
        serde_json::from_slice(&body).context("daemon sent invalid JSON")
    }
}

fn parse_response(raw: &[u8]) -> Result<(u16, Vec<u8>)> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| anyhow!("malformed HTTP response"))?;
    let head = std::str::from_utf8(&raw[..split])?;
    let body = &raw[split + 4..];
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow!("malformed status line"))?;
    let chunked = lines.any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    Ok((
        status,
        if chunked {
            dechunk(body)?
        } else {
            body.to_vec()
        },
    ))
}

fn dechunk(mut body: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = body
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| anyhow!("bad chunk"))?;
        let size_str = std::str::from_utf8(&body[..eol])?;
        let size = usize::from_str_radix(size_str.split(';').next().unwrap_or("0").trim(), 16)?;
        body = &body[eol + 2..];
        if size == 0 {
            return Ok(out);
        }
        if body.len() < size + 2 {
            bail!("truncated chunk");
        }
        out.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_chunked_responses() {
        let (s, b) = parse_response(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}").unwrap();
        assert_eq!((s, b.as_slice()), (200, b"{}".as_slice()));

        let raw = b"HTTP/1.1 201 Created\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n{\"a\r\n4\r\n\":1}\r\n0\r\n\r\n";
        let (s, b) = parse_response(raw).unwrap();
        assert_eq!(s, 201);
        assert_eq!(b, br#"{"a":1}"#);
    }
}
