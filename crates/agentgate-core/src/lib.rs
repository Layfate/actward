//! Core logic for AgentGate: JSON-RPC framing, MCP message inspection,
//! policy evaluation, secret redaction and tool pinning.
//!
//! Nothing in this crate does I/O beyond reading policy files, so it can be
//! tested without processes, sockets or a database.

pub mod api;
pub mod event;
pub mod jsonrpc;
pub mod mcp;
pub mod paths;
pub mod pin;
pub mod policy;
pub mod redact;

pub use event::{Decision, Source};
