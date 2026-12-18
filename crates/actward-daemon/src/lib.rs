//! `actward serve`: the local daemon.
//!
//! - Binds to 127.0.0.1 only.
//! - Every `/api` request needs the bearer token from `~/.actward/token`
//!   (or `?token=` for EventSource, which cannot set headers).
//! - `Host` and `Origin` are checked so a web page cannot reach the API
//!   through DNS rebinding.
//! - The dashboard is embedded in the binary.

mod routes;
mod state;

pub use state::{AppState, BusMsg, Shared};

use actward_store::Store;
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use rust_embed::RustEmbed;
use std::path::Path;
use std::time::Duration;

#[derive(RustEmbed)]
#[folder = "../../ui/dist"]
struct Assets;

/// Load the token, creating one on first use.
pub fn load_or_create_token(path: &Path) -> anyhow::Result<String> {
    if let Ok(t) = std::fs::read_to_string(path) {
        let t = t.trim().to_owned();
        if t.len() >= 32 {
            return Ok(t);
        }
    }
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, &token)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(token)
}

pub fn router(state: Shared) -> Router {
    let api = Router::new()
        .route(
            "/approvals",
            get(routes::list_approvals).post(routes::create_approval),
        )
        .route("/approvals/{id}", post(routes::decide_approval))
        .route("/sessions", get(routes::list_sessions))
        .route("/sessions/{id}", get(routes::get_session))
        .route("/sessions/{id}/events", get(routes::session_events))
        .route("/events", get(routes::recent_events))
        .route("/events/{id}", get(routes::get_event))
        .route("/search", get(routes::search))
        .route("/stats", get(routes::stats))
        .route("/pins", get(routes::list_pins))
        .route("/pins/{server}/accept", post(routes::accept_pins))
        .route("/policy", get(routes::get_policy))
        .route("/policy/test", post(routes::test_policy))
        .route("/policy/grants/{id}", delete(routes::revoke_grant))
        .route("/stream", get(routes::stream))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_token));

    Router::new()
        .route("/api/health", get(routes::health))
        .nest("/api", api)
        .fallback(static_asset)
        .layer(middleware::from_fn_with_state(state.clone(), check_host))
        .with_state(state)
}

/// Reject requests whose Host or Origin is not this daemon (DNS rebinding).
async fn check_host(State(st): State<Shared>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let port = st.port;
    let host_ok = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}"));
    if !host_ok {
        return (StatusCode::FORBIDDEN, "bad host").into_response();
    }
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|o| o.to_str().ok()) {
        let dev = std::env::var("ACTWARD_DEV_ORIGIN").ok();
        let ok = origin == format!("http://127.0.0.1:{port}")
            || origin == format!("http://localhost:{port}")
            || dev.as_deref() == Some(origin);
        if !ok {
            return (StatusCode::FORBIDDEN, "bad origin").into_response();
        }
    }
    next.run(req).await
}

async fn require_token(State(st): State<Shared>, req: Request, next: Next) -> Response {
    if token_ok(req.headers(), req.uri(), &st.token) {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            axum::Json(serde_json::json!({ "error": "missing or wrong token" })),
        )
            .into_response()
    }
}

fn token_ok(headers: &HeaderMap, uri: &Uri, token: &str) -> bool {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "));
    let query = uri
        .query()
        .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("token=")));
    bearer
        .or(query)
        .is_some_and(|t| constant_time_eq(t.as_bytes(), token.as_bytes()))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn static_asset(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let (file, path) = match Assets::get(path) {
        Some(f) if !path.is_empty() => (f, path),
        // Single-page app: unknown paths get index.html.
        _ => match Assets::get("index.html") {
            Some(f) => (f, "index.html"),
            None => return (StatusCode::NOT_FOUND, "dashboard not built").into_response(),
        },
    };
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    Response::builder()
        .header(header::CONTENT_TYPE, mime.as_ref())
        .header(header::CACHE_CONTROL, cache)
        .header("x-content-type-options", "nosniff")
        .header("x-frame-options", "DENY")
        .body(Body::from(file.data.into_owned()))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Watch the audit log for rows written by proxies and hooks, and push them
/// to dashboards.
pub fn spawn_event_poller(state: Shared) {
    tokio::spawn(async move {
        let mut last = state.store().latest_event_id().unwrap_or(0);
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            tick.tick().await;
            let rows = match state.store().events_after(last, 500) {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!("event poll failed: {e}");
                    continue;
                }
            };
            if let Some(max) = rows.iter().map(|r| r.id).max() {
                last = max;
                let _ = state.bus.send(BusMsg::Events { events: rows });
            }
        }
    });
}

pub struct ServeOptions {
    pub port: u16,
    pub db_path: std::path::PathBuf,
    pub token_path: std::path::PathBuf,
    pub retention_days: u32,
}

/// Run the daemon until Ctrl+C.
pub async fn serve(opts: ServeOptions, on_ready: impl FnOnce(&str)) -> anyhow::Result<()> {
    let token = load_or_create_token(&opts.token_path)?;
    let store = Store::open(&opts.db_path)?;
    let stale = store.cancel_stale_approvals()?;
    if stale > 0 {
        tracing::info!("cancelled {stale} approvals left over from a previous run");
    }
    let pruned = store.prune(opts.retention_days)?;
    if pruned > 0 {
        tracing::info!(
            "pruned {pruned} events older than {} days",
            opts.retention_days
        );
    }

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", opts.port))
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                "cannot listen on 127.0.0.1:{}: {e} (is another `actward serve` running?)",
                opts.port
            )
        })?;
    let port = listener.local_addr()?.port();
    let state = AppState::new(store, token.clone(), port);
    spawn_event_poller(state.clone());

    on_ready(&format!("http://127.0.0.1:{port}/#token={token}"));
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests;
