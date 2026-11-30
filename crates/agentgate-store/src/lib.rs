//! The audit log: one SQLite file shared by every AgentGate process.
//!
//! Many short-lived writers (one proxy per MCP server, one hook process per
//! built-in tool call) append concurrently, so the database runs in WAL mode
//! with a busy timeout. Payloads are stored **already redacted**.

use rusqlite::{Connection, OptionalExtension, params};
use rusqlite_migration::{M, Migrations};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("migration error: {0}")]
    Migration(#[from] rusqlite_migration::Error),
    #[error("cannot create {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// Payloads larger than this are stored as a truncated preview.
pub const MAX_PAYLOAD_BYTES: usize = 256 * 1024;

const MIGRATIONS: &[M<'static>] = &[M::up(
    r#"
CREATE TABLE sessions (
  id               TEXT PRIMARY KEY,
  source           TEXT NOT NULL,
  server_name      TEXT,
  agent            TEXT,
  agent_session_id TEXT,
  cwd              TEXT,
  command          TEXT,
  started_at       INTEGER NOT NULL,
  ended_at         INTEGER,
  exit_code        INTEGER
);
CREATE INDEX sessions_started ON sessions(started_at);

CREATE TABLE events (
  id           INTEGER PRIMARY KEY,
  session_id   TEXT NOT NULL REFERENCES sessions(id),
  ts           INTEGER NOT NULL,
  kind         TEXT NOT NULL,
  source       TEXT,
  server_name  TEXT,
  request_id   TEXT,
  tool         TEXT,
  decision     TEXT,
  rule_ids     TEXT,
  duration_ms  INTEGER,
  is_error     INTEGER NOT NULL DEFAULT 0,
  payload      TEXT NOT NULL
);
CREATE INDEX events_session_ts ON events(session_id, ts);
CREATE INDEX events_tool ON events(tool);
CREATE INDEX events_ts ON events(ts);

CREATE VIRTUAL TABLE events_fts USING fts5(tool, payload, content='events', content_rowid='id');
CREATE TRIGGER events_ai AFTER INSERT ON events BEGIN
  INSERT INTO events_fts(rowid, tool, payload) VALUES (new.id, new.tool, new.payload);
END;
CREATE TRIGGER events_ad AFTER DELETE ON events BEGIN
  INSERT INTO events_fts(events_fts, rowid, tool, payload) VALUES ('delete', old.id, old.tool, old.payload);
END;

CREATE TABLE tool_pins (
  server_name TEXT NOT NULL,
  tool        TEXT NOT NULL,
  hash        TEXT NOT NULL,
  definition  TEXT NOT NULL,
  pinned_at   INTEGER NOT NULL,
  PRIMARY KEY (server_name, tool)
);

CREATE TABLE tool_seen (
  server_name TEXT NOT NULL,
  tool        TEXT NOT NULL,
  hash        TEXT NOT NULL,
  definition  TEXT NOT NULL,
  seen_at     INTEGER NOT NULL,
  PRIMARY KEY (server_name, tool)
);

CREATE TABLE approvals (
  id           TEXT PRIMARY KEY,
  event_id     INTEGER,
  session_id   TEXT,
  source       TEXT NOT NULL,
  server_name  TEXT,
  tool         TEXT NOT NULL,
  args         TEXT NOT NULL,
  rule_ids     TEXT NOT NULL,
  reason       TEXT,
  cwd          TEXT,
  status       TEXT NOT NULL,
  created_at   INTEGER NOT NULL,
  expires_at   INTEGER NOT NULL,
  decided_at   INTEGER,
  remembered   INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX approvals_status ON approvals(status);
"#,
)];

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct NewSession {
    pub id: String,
    pub source: String,
    pub server_name: Option<String>,
    pub agent: Option<String>,
    pub agent_session_id: Option<String>,
    pub cwd: Option<String>,
    pub command: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionRow {
    pub id: String,
    pub source: String,
    pub server_name: Option<String>,
    pub agent: Option<String>,
    pub agent_session_id: Option<String>,
    pub cwd: Option<String>,
    pub command: Option<String>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub exit_code: Option<i64>,
    pub event_count: i64,
    pub tool_calls: i64,
    pub denied: i64,
    pub last_event_at: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct NewEvent {
    pub session_id: String,
    pub kind: String,
    pub source: Option<String>,
    pub server_name: Option<String>,
    pub request_id: Option<String>,
    pub tool: Option<String>,
    pub decision: Option<String>,
    pub rule_ids: Vec<String>,
    pub duration_ms: Option<i64>,
    pub is_error: bool,
    /// Must already be redacted.
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct EventRow {
    pub id: i64,
    pub session_id: String,
    pub ts: i64,
    pub kind: String,
    pub source: Option<String>,
    pub server_name: Option<String>,
    pub request_id: Option<String>,
    pub tool: Option<String>,
    pub decision: Option<String>,
    pub rule_ids: Vec<String>,
    pub duration_ms: Option<i64>,
    pub is_error: bool,
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize)]
pub struct PinRow {
    pub server_name: String,
    pub tool: String,
    pub hash: String,
    pub definition: Value,
    pub at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApprovalRow {
    pub id: String,
    pub event_id: Option<i64>,
    pub session_id: Option<String>,
    pub source: String,
    pub server_name: Option<String>,
    pub tool: String,
    pub args: Value,
    pub rule_ids: Vec<String>,
    pub reason: Option<String>,
    pub cwd: Option<String>,
    pub status: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub decided_at: Option<i64>,
    pub remembered: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Stats {
    pub sessions: i64,
    pub tool_calls_24h: i64,
    pub denied_24h: i64,
    pub asked_24h: i64,
    pub redactions_24h: i64,
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| StoreError::Io {
                path: dir.display().to_string(),
                source: e,
            })?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        // journal_mode returns a row, so it cannot go through execute().
        let _: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        conn.execute_batch(
            "PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA journal_size_limit=4194304;",
        )?;
        // `agentgate hook` is a fresh process per tool call. By default the
        // last connection to close checkpoints and deletes the -wal/-shm
        // files, so the next process recreates them: ~10 ms of file churn
        // per call on Windows. Keep them, and leave checkpointing to SQLite's
        // auto-checkpoint. Neither applies to in-memory databases.
        let mut persist: std::ffi::c_int = 1;
        let _ = conn.file_control(
            Some(rusqlite::MAIN_DB),
            rusqlite::FileControl::PersistWal(&mut persist),
        );
        Migrations::from_slice(MIGRATIONS).to_latest(&mut conn)?;
        Ok(Self { conn })
    }

    // -- sessions -----------------------------------------------------------

    pub fn insert_session(&self, s: &NewSession) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO sessions (id, source, server_name, agent, agent_session_id, cwd, command, started_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![s.id, s.source, s.server_name, s.agent, s.agent_session_id, s.cwd, s.command, now_ms()],
        )?;
        Ok(())
    }

    pub fn end_session(&self, id: &str, exit_code: Option<i32>) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET ended_at = ?2, exit_code = ?3 WHERE id = ?1",
            params![id, now_ms(), exit_code],
        )?;
        Ok(())
    }

    pub fn sessions(&self, limit: i64, before: Option<i64>) -> Result<Vec<SessionRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.source, s.server_name, s.agent, s.agent_session_id, s.cwd, s.command,
                    s.started_at, s.ended_at, s.exit_code,
                    COUNT(e.id),
                    COALESCE(SUM(e.kind = 'tool_call'), 0),
                    COALESCE(SUM(e.kind = 'tool_call' AND e.decision = 'deny'), 0),
                    MAX(e.ts)
             FROM sessions s LEFT JOIN events e ON e.session_id = s.id
             WHERE (?2 IS NULL OR s.started_at < ?2)
             GROUP BY s.id
             ORDER BY COALESCE(MAX(e.ts), s.started_at) DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit, before], session_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn session(&self, id: &str) -> Result<Option<SessionRow>> {
        Ok(self
            .conn
            .query_row(
                "SELECT s.id, s.source, s.server_name, s.agent, s.agent_session_id, s.cwd, s.command,
                        s.started_at, s.ended_at, s.exit_code,
                        COUNT(e.id),
                        COALESCE(SUM(e.kind = 'tool_call'), 0),
                        COALESCE(SUM(e.kind = 'tool_call' AND e.decision = 'deny'), 0),
                        MAX(e.ts)
                 FROM sessions s LEFT JOIN events e ON e.session_id = s.id
                 WHERE s.id = ?1 GROUP BY s.id",
                params![id],
                session_row,
            )
            .optional()?)
    }

    /// Distinct working directories seen, most recent first.
    pub fn known_cwds(&self, limit: i64) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT cwd FROM sessions WHERE cwd IS NOT NULL
             GROUP BY cwd ORDER BY MAX(started_at) DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // -- events -------------------------------------------------------------

    pub fn insert_event(&self, e: &NewEvent) -> Result<i64> {
        let payload = encode_payload(&e.payload);
        let rule_ids = serde_json::to_string(&e.rule_ids).unwrap_or_else(|_| "[]".into());
        self.conn.execute(
            "INSERT INTO events (session_id, ts, kind, source, server_name, request_id, tool, decision, rule_ids, duration_ms, is_error, payload)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                e.session_id,
                now_ms(),
                e.kind,
                e.source,
                e.server_name,
                e.request_id,
                e.tool,
                e.decision,
                rule_ids,
                e.duration_ms,
                e.is_error,
                payload
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Insert many events in one transaction. Returns their ids in order.
    pub fn insert_events(&mut self, events: &[NewEvent]) -> Result<Vec<i64>> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        let tx = self.conn.transaction()?;
        let mut ids = Vec::with_capacity(events.len());
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO events (session_id, ts, kind, source, server_name, request_id, tool, decision, rule_ids, duration_ms, is_error, payload)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )?;
            for e in events {
                stmt.execute(params![
                    e.session_id,
                    now_ms(),
                    e.kind,
                    e.source,
                    e.server_name,
                    e.request_id,
                    e.tool,
                    e.decision,
                    serde_json::to_string(&e.rule_ids).unwrap_or_else(|_| "[]".into()),
                    e.duration_ms,
                    e.is_error,
                    encode_payload(&e.payload)
                ])?;
                ids.push(tx.last_insert_rowid());
            }
        }
        tx.commit()?;
        Ok(ids)
    }

    /// Events with `id > after_id`, oldest first.
    pub fn events_after(&self, after_id: i64, limit: i64) -> Result<Vec<EventRow>> {
        self.query_events(
            &format!("SELECT {EVENT_COLS} FROM events WHERE id > ?1 ORDER BY id ASC LIMIT ?2"),
            params![after_id, limit],
        )
    }

    /// The newest `limit` events, newest first.
    pub fn recent_events(&self, limit: i64, before_id: Option<i64>) -> Result<Vec<EventRow>> {
        self.query_events(
            &format!(
                "SELECT {EVENT_COLS} FROM events WHERE (?2 IS NULL OR id < ?2) ORDER BY id DESC LIMIT ?1"
            ),
            params![limit, before_id],
        )
    }

    pub fn session_events(
        &self,
        session_id: &str,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<EventRow>> {
        self.query_events(
            &format!(
                "SELECT {EVENT_COLS} FROM events WHERE session_id = ?1 AND id > ?2 ORDER BY id ASC LIMIT ?3"
            ),
            params![session_id, after_id, limit],
        )
    }

    pub fn event(&self, id: i64) -> Result<Option<EventRow>> {
        Ok(self
            .query_events(
                &format!("SELECT {EVENT_COLS} FROM events WHERE id = ?1"),
                params![id],
            )?
            .into_iter()
            .next())
    }

    /// Full-text search over tool names and payloads. Each word of `query`
    /// is quoted, so user input can never be FTS syntax.
    pub fn search(&self, query: &str, limit: i64) -> Result<Vec<EventRow>> {
        let fts: Vec<String> = query
            .split_whitespace()
            .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
            .collect();
        if fts.is_empty() {
            return Ok(Vec::new());
        }
        let cols: Vec<String> = EVENT_COLS.split(", ").map(|c| format!("e.{c}")).collect();
        let cols = cols.join(", ");
        self.query_events(
            &format!(
                "SELECT {cols} FROM events_fts f JOIN events e ON e.id = f.rowid
                 WHERE events_fts MATCH ?1 ORDER BY e.id DESC LIMIT ?2"
            ),
            params![fts.join(" "), limit],
        )
    }

    pub fn latest_event_id(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM events", [], |r| r.get(0))?)
    }

    pub fn stats(&self) -> Result<Stats> {
        let since = now_ms() - 24 * 60 * 60 * 1000;
        let (calls, denied, asked): (i64, i64, i64) = self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(decision = 'deny'), 0), COALESCE(SUM(decision = 'ask'), 0)
             FROM events WHERE kind = 'tool_call' AND ts >= ?1",
            params![since],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let redactions: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM events WHERE ts >= ?1 AND payload LIKE '%[REDACTED:%'",
            params![since],
            |r| r.get(0),
        )?;
        let sessions: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))?;
        Ok(Stats {
            sessions,
            tool_calls_24h: calls,
            denied_24h: denied,
            asked_24h: asked,
            redactions_24h: redactions,
        })
    }

    fn query_events(&self, sql: &str, p: impl rusqlite::Params) -> Result<Vec<EventRow>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(p, |r| {
            let rule_ids: String = r.get(9)?;
            let payload: String = r.get(12)?;
            Ok(EventRow {
                id: r.get(0)?,
                session_id: r.get(1)?,
                ts: r.get(2)?,
                kind: r.get(3)?,
                source: r.get(4)?,
                server_name: r.get(5)?,
                request_id: r.get(6)?,
                tool: r.get(7)?,
                decision: r.get(8)?,
                rule_ids: serde_json::from_str(&rule_ids).unwrap_or_default(),
                duration_ms: r.get(10)?,
                is_error: r.get(11)?,
                payload: serde_json::from_str(&payload).unwrap_or(Value::String(payload)),
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Delete events and ended sessions older than `days`. Returns the number
    /// of events removed.
    pub fn prune(&self, days: u32) -> Result<usize> {
        let cutoff = now_ms() - i64::from(days) * 24 * 60 * 60 * 1000;
        let n = self
            .conn
            .execute("DELETE FROM events WHERE ts < ?1", params![cutoff])?;
        self.conn.execute(
            "DELETE FROM sessions WHERE started_at < ?1
               AND NOT EXISTS (SELECT 1 FROM events e WHERE e.session_id = sessions.id)",
            params![cutoff],
        )?;
        self.conn.execute(
            "DELETE FROM approvals WHERE created_at < ?1 AND status != 'pending'",
            params![cutoff],
        )?;
        Ok(n)
    }

    // -- pins ---------------------------------------------------------------

    pub fn pins(&self, server: &str) -> Result<BTreeMap<String, String>> {
        self.hash_map(
            "SELECT tool, hash FROM tool_pins WHERE server_name = ?1",
            server,
        )
    }

    pub fn seen(&self, server: &str) -> Result<BTreeMap<String, String>> {
        self.hash_map(
            "SELECT tool, hash FROM tool_seen WHERE server_name = ?1",
            server,
        )
    }

    fn hash_map(&self, sql: &str, server: &str) -> Result<BTreeMap<String, String>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![server], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Replace the "last seen" tool set for a server: `(tool, hash, definition)`.
    pub fn set_seen(&mut self, server: &str, tools: &[(String, String, Value)]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM tool_seen WHERE server_name = ?1",
            params![server],
        )?;
        let now = now_ms();
        for (tool, hash, def) in tools {
            tx.execute(
                "INSERT INTO tool_seen (server_name, tool, hash, definition, seen_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![server, tool, hash, def.to_string(), now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Make the last-seen tool set the pinned one.
    pub fn accept_seen(&mut self, server: &str) -> Result<usize> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM tool_pins WHERE server_name = ?1",
            params![server],
        )?;
        let n = tx.execute(
            "INSERT INTO tool_pins (server_name, tool, hash, definition, pinned_at)
             SELECT server_name, tool, hash, definition, ?2 FROM tool_seen WHERE server_name = ?1",
            params![server, now_ms()],
        )?;
        tx.commit()?;
        Ok(n)
    }

    pub fn has_pins(&self, server: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM tool_pins WHERE server_name = ?1 LIMIT 1",
                params![server],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn pinned_servers(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT server_name FROM tool_pins UNION SELECT server_name FROM tool_seen ORDER BY 1",
        )?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn pin_rows(&self, server: &str) -> Result<Vec<PinRow>> {
        self.pin_query("SELECT server_name, tool, hash, definition, pinned_at FROM tool_pins WHERE server_name = ?1 ORDER BY tool", server)
    }

    pub fn seen_rows(&self, server: &str) -> Result<Vec<PinRow>> {
        self.pin_query("SELECT server_name, tool, hash, definition, seen_at FROM tool_seen WHERE server_name = ?1 ORDER BY tool", server)
    }

    fn pin_query(&self, sql: &str, server: &str) -> Result<Vec<PinRow>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![server], |r| {
            let def: String = r.get(3)?;
            Ok(PinRow {
                server_name: r.get(0)?,
                tool: r.get(1)?,
                hash: r.get(2)?,
                definition: serde_json::from_str(&def).unwrap_or(Value::Null),
                at: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // -- approvals ----------------------------------------------------------

    pub fn insert_approval(&self, a: &ApprovalRow) -> Result<()> {
        self.conn.execute(
            "INSERT INTO approvals (id, event_id, session_id, source, server_name, tool, args, rule_ids, reason, cwd, status, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                a.id,
                a.event_id,
                a.session_id,
                a.source,
                a.server_name,
                a.tool,
                a.args.to_string(),
                serde_json::to_string(&a.rule_ids).unwrap_or_default(),
                a.reason,
                a.cwd,
                a.status,
                a.created_at,
                a.expires_at
            ],
        )?;
        Ok(())
    }

    /// Set the final status of a pending approval. Returns false if it was
    /// already decided.
    pub fn decide_approval(&self, id: &str, status: &str, remembered: bool) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE approvals SET status = ?2, decided_at = ?3, remembered = ?4 WHERE id = ?1 AND status = 'pending'",
            params![id, status, now_ms(), remembered],
        )?;
        Ok(n == 1)
    }

    /// Mark approvals left pending by a previous daemon run as cancelled.
    pub fn cancel_stale_approvals(&self) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE approvals SET status = 'cancelled', decided_at = ?1 WHERE status = 'pending'",
            params![now_ms()],
        )?)
    }

    pub fn approvals(&self, status: Option<&str>, limit: i64) -> Result<Vec<ApprovalRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, event_id, session_id, source, server_name, tool, args, rule_ids, reason, cwd, status,
                    created_at, expires_at, decided_at, remembered
             FROM approvals WHERE (?1 IS NULL OR status = ?1) ORDER BY created_at DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![status, limit], |r| {
            let args: String = r.get(6)?;
            let rule_ids: String = r.get(7)?;
            Ok(ApprovalRow {
                id: r.get(0)?,
                event_id: r.get(1)?,
                session_id: r.get(2)?,
                source: r.get(3)?,
                server_name: r.get(4)?,
                tool: r.get(5)?,
                args: serde_json::from_str(&args).unwrap_or(Value::Null),
                rule_ids: serde_json::from_str(&rule_ids).unwrap_or_default(),
                reason: r.get(8)?,
                cwd: r.get(9)?,
                status: r.get(10)?,
                created_at: r.get(11)?,
                expires_at: r.get(12)?,
                decided_at: r.get(13)?,
                remembered: r.get(14)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

const EVENT_COLS: &str = "id, session_id, ts, kind, source, server_name, request_id, tool, decision, rule_ids, duration_ms, is_error, payload";

fn session_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRow> {
    Ok(SessionRow {
        id: r.get(0)?,
        source: r.get(1)?,
        server_name: r.get(2)?,
        agent: r.get(3)?,
        agent_session_id: r.get(4)?,
        cwd: r.get(5)?,
        command: r.get(6)?,
        started_at: r.get(7)?,
        ended_at: r.get(8)?,
        exit_code: r.get(9)?,
        event_count: r.get(10)?,
        tool_calls: r.get(11)?,
        denied: r.get(12)?,
        last_event_at: r.get(13)?,
    })
}

fn encode_payload(payload: &Value) -> String {
    let text = payload.to_string();
    if text.len() <= MAX_PAYLOAD_BYTES {
        return text;
    }
    let mut cut = 4096;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    serde_json::json!({
        "truncated": true,
        "original_bytes": text.len(),
        "preview": &text[..cut],
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store_with_session() -> Store {
        let s = Store::open_in_memory().unwrap();
        s.insert_session(&NewSession {
            id: "s1".into(),
            source: "mcp".into(),
            server_name: Some("github".into()),
            cwd: Some("/repo".into()),
            ..Default::default()
        })
        .unwrap();
        s
    }

    fn call(tool: &str, decision: &str, payload: Value) -> NewEvent {
        NewEvent {
            session_id: "s1".into(),
            kind: "tool_call".into(),
            tool: Some(tool.into()),
            decision: Some(decision.into()),
            rule_ids: vec!["r1".into()],
            payload,
            ..Default::default()
        }
    }

    #[test]
    fn events_round_trip_and_count() {
        let s = store_with_session();
        let a = s
            .insert_event(&call("create_issue", "ask", json!({"title":"hello world"})))
            .unwrap();
        let b = s
            .insert_event(&call("delete_repo", "deny", json!({"repo":"x"})))
            .unwrap();
        assert!(b > a);

        let after = s.events_after(a, 10).unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].tool.as_deref(), Some("delete_repo"));
        assert_eq!(after[0].rule_ids, vec!["r1"]);

        let sess = s.session("s1").unwrap().unwrap();
        assert_eq!(sess.tool_calls, 2);
        assert_eq!(sess.denied, 1);
        assert_eq!(s.known_cwds(10).unwrap(), vec!["/repo"]);
        assert_eq!(s.stats().unwrap().denied_24h, 1);
    }

    #[test]
    fn search_is_injection_safe() {
        let s = store_with_session();
        s.insert_event(&call(
            "create_issue",
            "allow",
            json!({"title":"flaky test in CI"}),
        ))
        .unwrap();
        assert_eq!(s.search("flaky", 10).unwrap().len(), 1);
        assert_eq!(s.search("create_issue", 10).unwrap().len(), 1);
        // FTS syntax characters must not error.
        assert!(s.search("\" OR * NEAR(", 10).is_ok());
        assert!(s.search("   ", 10).unwrap().is_empty());
    }

    #[test]
    fn large_payloads_are_truncated() {
        let s = store_with_session();
        let big = "x".repeat(MAX_PAYLOAD_BYTES + 10);
        let id = s
            .insert_event(&call("t", "allow", json!({ "data": big })))
            .unwrap();
        let e = s.event(id).unwrap().unwrap();
        assert_eq!(e.payload["truncated"], json!(true));
    }

    #[test]
    fn pins_accept_and_diff() {
        let mut s = store_with_session();
        s.set_seen(
            "gh",
            &[
                ("a".into(), "1".into(), json!({})),
                ("b".into(), "2".into(), json!({})),
            ],
        )
        .unwrap();
        assert!(!s.has_pins("gh").unwrap());
        assert_eq!(s.accept_seen("gh").unwrap(), 2);
        assert!(s.has_pins("gh").unwrap());
        s.set_seen(
            "gh",
            &[
                ("a".into(), "1".into(), json!({})),
                ("b".into(), "X".into(), json!({})),
            ],
        )
        .unwrap();
        let d = agentgate_core::pin::diff(&s.pins("gh").unwrap(), &s.seen("gh").unwrap());
        assert_eq!(d.changed, vec!["b"]);
        assert_eq!(s.pinned_servers().unwrap(), vec!["gh"]);
    }

    #[test]
    fn approvals_decide_once() {
        let s = store_with_session();
        let row = ApprovalRow {
            id: "ap1".into(),
            event_id: None,
            session_id: Some("s1".into()),
            source: "mcp".into(),
            server_name: Some("github".into()),
            tool: "create_issue".into(),
            args: json!({}),
            rule_ids: vec![],
            reason: None,
            cwd: None,
            status: "pending".into(),
            created_at: now_ms(),
            expires_at: now_ms() + 1000,
            decided_at: None,
            remembered: false,
        };
        s.insert_approval(&row).unwrap();
        assert!(s.decide_approval("ap1", "approved", false).unwrap());
        assert!(!s.decide_approval("ap1", "denied", false).unwrap());
        assert_eq!(s.approvals(Some("approved"), 10).unwrap().len(), 1);
    }

    #[test]
    fn prune_removes_old_events() {
        let s = store_with_session();
        s.insert_event(&call("t", "allow", json!({}))).unwrap();
        s.conn.execute("UPDATE events SET ts = 0", []).unwrap();
        assert_eq!(s.prune(30).unwrap(), 1);
        assert!(
            s.search("t", 10).unwrap().is_empty(),
            "FTS index follows deletes"
        );
    }
}
