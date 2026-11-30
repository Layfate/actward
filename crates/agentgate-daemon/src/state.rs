//! Shared daemon state: the store, the pending approval queue and the bus
//! that pushes changes to dashboards.

use agentgate_core::api::{ApprovalOutcome, ApprovalRequest, ApprovalStatus};
use agentgate_core::policy::{Call, PolicySources, append_grant, grant_for_call};
use agentgate_store::{ApprovalRow, Store, new_id, now_ms};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, oneshot};

/// Messages pushed to dashboards over `/api/stream`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BusMsg {
    Events {
        events: Vec<agentgate_store::EventRow>,
    },
    ApprovalAdded {
        approval: Box<ApprovalRow>,
    },
    ApprovalResolved {
        id: String,
        status: ApprovalStatus,
        remembered: bool,
    },
    PinsChanged {
        server: String,
    },
}

struct Pending {
    row: ApprovalRow,
    tx: oneshot::Sender<(ApprovalStatus, bool)>,
}

pub struct AppState {
    pub store: Mutex<Store>,
    pub token: String,
    pub port: u16,
    pub bus: broadcast::Sender<BusMsg>,
    pending: Mutex<HashMap<String, Pending>>,
}

pub type Shared = Arc<AppState>;

impl AppState {
    pub fn new(store: Store, token: String, port: u16) -> Shared {
        let (bus, _) = broadcast::channel(512);
        Arc::new(Self {
            store: Mutex::new(store),
            token,
            port,
            bus,
            pending: Mutex::new(HashMap::new()),
        })
    }

    pub fn store(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn pending(&self) -> Vec<ApprovalRow> {
        let mut rows: Vec<ApprovalRow> = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|p| p.row.clone())
            .collect();
        rows.sort_by_key(|r| r.created_at);
        rows
    }

    /// Register a new approval request. Returns its id and the receiver that
    /// resolves when someone decides.
    pub fn open_approval(
        &self,
        req: &ApprovalRequest,
    ) -> (String, oneshot::Receiver<(ApprovalStatus, bool)>, u64) {
        let timeout = req.timeout_secs.clamp(1, 3600);
        let now = now_ms();
        let row = ApprovalRow {
            id: new_id(),
            event_id: req.event_id,
            session_id: Some(req.session_id.clone()),
            source: req.source.as_str().to_owned(),
            server_name: req.server.clone(),
            tool: req.tool.clone(),
            args: req.args.clone(),
            rule_ids: req.rule_ids.clone(),
            reason: req.reason.clone(),
            cwd: req.cwd.clone(),
            status: ApprovalStatus::Pending.as_str().to_owned(),
            created_at: now,
            expires_at: now + (timeout as i64) * 1000,
            decided_at: None,
            remembered: false,
        };
        if let Err(e) = self.store().insert_approval(&row) {
            tracing::warn!("could not record approval: {e}");
        }
        let (tx, rx) = oneshot::channel();
        let id = row.id.clone();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                id.clone(),
                Pending {
                    row: row.clone(),
                    tx,
                },
            );
        let _ = self.bus.send(BusMsg::ApprovalAdded {
            approval: Box::new(row),
        });
        (id, rx, timeout)
    }

    /// Resolve a pending approval. Returns `None` if it is not pending
    /// (already decided, timed out or unknown).
    pub fn resolve(
        &self,
        id: &str,
        status: ApprovalStatus,
        remember: bool,
    ) -> Option<ApprovalOutcome> {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)?;
        let mut remembered = false;
        if remember && status == ApprovalStatus::Approved {
            match write_grant(&pending.row) {
                Ok(()) => remembered = true,
                Err(e) => tracing::warn!("could not remember approval {id}: {e}"),
            }
        }
        if let Err(e) = self
            .store()
            .decide_approval(id, status.as_str(), remembered)
        {
            tracing::warn!("could not record decision for {id}: {e}");
        }
        let _ = pending.tx.send((status, remembered));
        let _ = self.bus.send(BusMsg::ApprovalResolved {
            id: id.to_owned(),
            status,
            remembered,
        });
        Some(ApprovalOutcome {
            id: id.to_owned(),
            status,
            remembered,
        })
    }
}

/// Write an "Always allow" grant for the project the call came from.
fn write_grant(row: &ApprovalRow) -> anyhow::Result<()> {
    let cwd = row
        .cwd
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("approval has no working directory"))?;
    let sources = PolicySources::for_cwd(Path::new(cwd));
    let source = match row.source.as_str() {
        "builtin" => agentgate_core::Source::Builtin,
        _ => agentgate_core::Source::Mcp,
    };
    let args: &Value = &row.args;
    let call = Call {
        source,
        server: row.server_name.as_deref(),
        tool: &row.tool,
        args,
    };
    let grant = grant_for_call(
        format!("grant-{}", &row.id[row.id.len() - 12..]),
        now_iso(),
        &call,
    );
    append_grant(&sources.grants, grant)?;
    Ok(())
}

fn now_iso() -> String {
    // Seconds since the epoch is unambiguous and needs no date library.
    format!("unix:{}", now_ms() / 1000)
}
