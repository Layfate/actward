//! Wire types shared by the daemon and its clients (proxies and hooks).

use crate::event::Source;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Sent by a proxy or hook to `POST /api/approvals`. The request long-polls
/// until the call is approved, denied, or times out.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub session_id: String,
    pub event_id: Option<i64>,
    pub source: Source,
    pub server: Option<String>,
    pub tool: String,
    /// Redacted arguments, for display.
    pub args: Value,
    /// Unredacted arguments are never sent; grants are built from these
    /// redacted ones, so a grant can never contain a secret.
    pub rule_ids: Vec<String>,
    pub reason: Option<String>,
    pub cwd: Option<String>,
    pub timeout_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Denied,
    Timeout,
    Cancelled,
}

impl ApprovalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ApprovalStatus::Pending => "pending",
            ApprovalStatus::Approved => "approved",
            ApprovalStatus::Denied => "denied",
            ApprovalStatus::Timeout => "timeout",
            ApprovalStatus::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalOutcome {
    pub id: String,
    pub status: ApprovalStatus,
    pub remembered: bool,
}

/// Sent by the dashboard to `POST /api/approvals/{id}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalDecision {
    pub approve: bool,
    #[serde(default)]
    pub remember: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Health {
    pub ok: bool,
    pub version: String,
    pub pid: u32,
}
