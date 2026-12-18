//! HTTP handlers.

use crate::state::{BusMsg, Shared};
use actward_core::api::{
    ApprovalDecision, ApprovalOutcome, ApprovalRequest, ApprovalStatus, Health,
};
use actward_core::pin::diff;
use actward_core::policy::{Call, Policy, PolicySources};
use actward_core::{Decision, Source};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::convert::Infallible;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl<E: std::fmt::Display> From<E> for ApiError {
    fn from(e: E) -> Self {
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }
}

fn not_found(what: &str) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, format!("{what} not found"))
}

type ApiResult<T> = Result<Json<T>, ApiError>;

pub async fn health() -> Json<Health> {
    Json(Health {
        ok: true,
        version: env!("CARGO_PKG_VERSION").into(),
        pid: std::process::id(),
    })
}

// -- approvals ----------------------------------------------------------------

/// Long-polls until the call is decided, times out, or the client goes away.
pub async fn create_approval(
    State(st): State<Shared>,
    Json(req): Json<ApprovalRequest>,
) -> Json<ApprovalOutcome> {
    let (id, rx, timeout) = st.open_approval(&req);

    // If the proxy disconnects (agent cancelled the call, process died),
    // this future is dropped and the guard cancels the approval.
    struct Guard {
        st: Shared,
        id: String,
        armed: bool,
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            if self.armed {
                self.st.resolve(&self.id, ApprovalStatus::Cancelled, false);
            }
        }
    }
    let mut guard = Guard {
        st: st.clone(),
        id: id.clone(),
        armed: true,
    };

    let outcome = match tokio::time::timeout(std::time::Duration::from_secs(timeout), rx).await {
        Ok(Ok((status, remembered))) => ApprovalOutcome {
            id: id.clone(),
            status,
            remembered,
        },
        Ok(Err(_)) => ApprovalOutcome {
            id: id.clone(),
            status: ApprovalStatus::Cancelled,
            remembered: false,
        },
        Err(_) => st
            .resolve(&id, ApprovalStatus::Timeout, false)
            .unwrap_or(ApprovalOutcome {
                id: id.clone(),
                status: ApprovalStatus::Timeout,
                remembered: false,
            }),
    };
    guard.armed = false;
    Json(outcome)
}

pub async fn decide_approval(
    State(st): State<Shared>,
    Path(id): Path<String>,
    Json(d): Json<ApprovalDecision>,
) -> ApiResult<ApprovalOutcome> {
    let status = if d.approve {
        ApprovalStatus::Approved
    } else {
        ApprovalStatus::Denied
    };
    st.resolve(&id, status, d.remember)
        .map(Json)
        .ok_or_else(|| not_found("pending approval"))
}

#[derive(Deserialize)]
pub struct ApprovalQuery {
    status: Option<String>,
    limit: Option<i64>,
}

pub async fn list_approvals(
    State(st): State<Shared>,
    Query(q): Query<ApprovalQuery>,
) -> ApiResult<Value> {
    if q.status.as_deref() == Some("pending") {
        return Ok(Json(json!(st.pending())));
    }
    let rows = st
        .store()
        .approvals(q.status.as_deref(), q.limit.unwrap_or(100).clamp(1, 1000))?;
    Ok(Json(json!(rows)))
}

// -- sessions and events --------------------------------------------------------

#[derive(Deserialize)]
pub struct Page {
    limit: Option<i64>,
    before: Option<i64>,
    after: Option<i64>,
}

pub async fn list_sessions(State(st): State<Shared>, Query(p): Query<Page>) -> ApiResult<Value> {
    let rows = st
        .store()
        .sessions(p.limit.unwrap_or(100).clamp(1, 1000), p.before)?;
    Ok(Json(json!(rows)))
}

pub async fn get_session(State(st): State<Shared>, Path(id): Path<String>) -> ApiResult<Value> {
    let s = st
        .store()
        .session(&id)?
        .ok_or_else(|| not_found("session"))?;
    Ok(Json(json!(s)))
}

pub async fn session_events(
    State(st): State<Shared>,
    Path(id): Path<String>,
    Query(p): Query<Page>,
) -> ApiResult<Value> {
    let rows = st.store().session_events(
        &id,
        p.after.unwrap_or(0),
        p.limit.unwrap_or(500).clamp(1, 5000),
    )?;
    Ok(Json(json!(rows)))
}

pub async fn recent_events(State(st): State<Shared>, Query(p): Query<Page>) -> ApiResult<Value> {
    let rows = st
        .store()
        .recent_events(p.limit.unwrap_or(200).clamp(1, 2000), p.before)?;
    Ok(Json(json!(rows)))
}

pub async fn get_event(State(st): State<Shared>, Path(id): Path<i64>) -> ApiResult<Value> {
    let e = st.store().event(id)?.ok_or_else(|| not_found("event"))?;
    Ok(Json(json!(e)))
}

#[derive(Deserialize)]
pub struct SearchQuery {
    q: String,
    limit: Option<i64>,
}

pub async fn search(State(st): State<Shared>, Query(q): Query<SearchQuery>) -> ApiResult<Value> {
    let rows = st
        .store()
        .search(&q.q, q.limit.unwrap_or(200).clamp(1, 2000))?;
    Ok(Json(json!(rows)))
}

pub async fn stats(State(st): State<Shared>) -> ApiResult<Value> {
    let store = st.store();
    let stats = store.stats()?;
    Ok(Json(
        json!({ "stats": stats, "pending": st.pending().len() }),
    ))
}

// -- pins -----------------------------------------------------------------------

#[derive(Serialize)]
struct ServerPins {
    server: String,
    pinned: Vec<actward_store::PinRow>,
    seen: Vec<actward_store::PinRow>,
    diff: actward_core::pin::PinDiff,
}

pub async fn list_pins(State(st): State<Shared>) -> ApiResult<Value> {
    let store = st.store();
    let mut out = Vec::new();
    for server in store.pinned_servers()? {
        let d = diff(&store.pins(&server)?, &store.seen(&server)?);
        out.push(ServerPins {
            pinned: store.pin_rows(&server)?,
            seen: store.seen_rows(&server)?,
            diff: d,
            server,
        });
    }
    Ok(Json(json!(out)))
}

pub async fn accept_pins(State(st): State<Shared>, Path(server): Path<String>) -> ApiResult<Value> {
    let n = st
        .store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .accept_seen(&server)?;
    let _ = st.bus.send(BusMsg::PinsChanged {
        server: server.clone(),
    });
    Ok(Json(json!({ "server": server, "pinned": n })))
}

// -- policy -----------------------------------------------------------------------

#[derive(Deserialize)]
pub struct CwdQuery {
    cwd: Option<String>,
}

fn sources_for(cwd: Option<&str>) -> PolicySources {
    let cwd = cwd
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    PolicySources::for_cwd(&cwd)
}

fn load_policy(cwd: Option<&str>) -> Result<(PolicySources, Policy), ApiError> {
    let sources = sources_for(cwd);
    let policy = sources
        .load()
        .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))?;
    Ok((sources, policy))
}

pub async fn get_policy(State(st): State<Shared>, Query(q): Query<CwdQuery>) -> ApiResult<Value> {
    let projects = st.store().known_cwds(50)?;
    let (sources, policy) = match load_policy(q.cwd.as_deref()) {
        Ok(v) => v,
        Err(ApiError(_, msg)) => return Ok(Json(json!({ "error": msg, "projects": projects }))),
    };
    let rules: Vec<Value> = policy
        .rules
        .iter()
        .map(|r| json!({ "id": r.id, "decision": r.decision, "reason": r.reason, "layer": r.layer, "match": r.spec }))
        .collect();
    let grants: Vec<Value> = policy
        .grants
        .iter()
        .map(|g| json!({ "id": g.id, "match": g.spec }))
        .collect();
    Ok(Json(json!({
        "project_root": sources.project_root,
        "files": policy.files,
        "settings": policy.settings,
        "ignored_settings": policy.ignored_settings,
        "rules": rules,
        "grants": grants,
        "projects": projects,
    })))
}

/// Remove one remembered approval ("Always allow") for the project that
/// contains `cwd`. Agents pick the change up on their next call.
pub async fn revoke_grant(Path(id): Path<String>, Query(q): Query<CwdQuery>) -> ApiResult<Value> {
    let sources = sources_for(q.cwd.as_deref());
    if !actward_core::policy::remove_grant(&sources.grants, &id)? {
        return Err(not_found(&format!("remembered approval {id}")));
    }
    Ok(Json(json!({ "id": id, "revoked": true })))
}

#[derive(Deserialize)]
pub struct TestCall {
    cwd: Option<String>,
    source: Source,
    server: Option<String>,
    tool: String,
    #[serde(default)]
    args: Value,
}

pub async fn test_policy(Json(t): Json<TestCall>) -> ApiResult<Value> {
    let (_, policy) = load_policy(t.cwd.as_deref())?;
    let args = if t.args.is_null() { json!({}) } else { t.args };
    let call = Call {
        source: t.source,
        server: t.server.as_deref(),
        tool: &t.tool,
        args: &args,
    };
    let eval = policy.evaluate(&call);
    let summary = match eval.decision {
        Decision::Allow => "allowed",
        Decision::Ask => "needs approval",
        Decision::Deny => "blocked",
    };
    Ok(Json(
        json!({ "evaluation": eval, "deciding_rule": eval.deciding_rule(), "summary": summary }),
    ))
}

// -- live stream ------------------------------------------------------------------

pub async fn stream(
    State(st): State<Shared>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = st.bus.subscribe();
    let hello = tokio_stream::once(Ok(Event::default().event("hello").data("{}")));
    let msgs = BroadcastStream::new(rx).filter_map(|m| {
        // A lagged receiver skips messages; the dashboard refetches on gaps.
        let msg = m.ok()?;
        let data = serde_json::to_string(&msg).ok()?;
        Some(Ok(Event::default().data(data)))
    });
    Sse::new(hello.chain(msgs)).keep_alive(KeepAlive::default())
}
