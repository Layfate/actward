use super::*;
use actward_core::Source;
use actward_core::api::{ApprovalOutcome, ApprovalRequest, ApprovalStatus};
use axum::http::Request;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";
const PORT: u16 = 7878;

fn app() -> (Shared, Router) {
    let state = AppState::new(Store::open_in_memory().unwrap(), TOKEN.into(), PORT);
    (state.clone(), router(state))
}

fn req(method: &str, uri: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("host", format!("127.0.0.1:{PORT}"))
        .header("authorization", format!("Bearer {TOKEN}"))
}

async fn send(app: &Router, r: Request<Body>) -> (StatusCode, Value) {
    let resp = app.clone().oneshot(r).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn json_body(v: &Value) -> Body {
    Body::from(serde_json::to_vec(v).unwrap())
}

fn approval_request(timeout_secs: u64) -> ApprovalRequest {
    ApprovalRequest {
        session_id: "s1".into(),
        event_id: None,
        source: Source::Mcp,
        server: Some("github".into()),
        tool: "create_issue".into(),
        args: json!({"title": "x"}),
        rule_ids: vec!["confirm-github-writes".into()],
        reason: None,
        cwd: None,
        timeout_secs,
    }
}

#[tokio::test]
async fn health_is_public_but_api_needs_token() {
    let (_, app) = app();
    let r = Request::get("/api/health")
        .header("host", format!("127.0.0.1:{PORT}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, r).await.0, StatusCode::OK);

    let r = Request::get("/api/sessions")
        .header("host", format!("127.0.0.1:{PORT}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, r).await.0, StatusCode::UNAUTHORIZED);

    let r = Request::get("/api/sessions")
        .header("host", format!("127.0.0.1:{PORT}"))
        .header("authorization", "Bearer wrong")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, r).await.0, StatusCode::UNAUTHORIZED);

    assert_eq!(
        send(
            &app,
            req("GET", "/api/sessions").body(Body::empty()).unwrap()
        )
        .await
        .0,
        StatusCode::OK
    );

    let r = Request::get(format!("/api/sessions?token={TOKEN}"))
        .header("host", format!("127.0.0.1:{PORT}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        send(&app, r).await.0,
        StatusCode::OK,
        "query token works for EventSource"
    );
}

#[tokio::test]
async fn rejects_foreign_hosts_and_origins() {
    let (_, app) = app();
    let r = req("GET", "/api/sessions")
        .header("host", "evil.example:7878")
        .body(Body::empty())
        .unwrap();
    // The builder appends a second Host; replace instead.
    let mut r = r;
    r.headers_mut()
        .insert("host", "evil.example:7878".parse().unwrap());
    assert_eq!(send(&app, r).await.0, StatusCode::FORBIDDEN);

    let r = req("GET", "/api/sessions")
        .header("origin", "https://evil.example")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, r).await.0, StatusCode::FORBIDDEN);

    let r = req("GET", "/api/sessions")
        .header("origin", format!("http://127.0.0.1:{PORT}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&app, r).await.0, StatusCode::OK);
}

#[tokio::test]
async fn approval_round_trip() {
    let (state, app) = app();
    let body = serde_json::to_value(approval_request(30)).unwrap();
    let waiter = {
        let app = app.clone();
        tokio::spawn(async move {
            send(
                &app,
                req("POST", "/api/approvals")
                    .header("content-type", "application/json")
                    .body(json_body(&body))
                    .unwrap(),
            )
            .await
        })
    };

    // Wait for the request to be registered.
    let mut pending = Vec::new();
    for _ in 0..100 {
        pending = state.pending();
        if !pending.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(pending.len(), 1);
    let (status, listed) = send(
        &app,
        req("GET", "/api/approvals?status=pending")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed.as_array().unwrap().len(), 1);

    let id = pending[0].id.clone();
    let (status, _) = send(
        &app,
        req("POST", &format!("/api/approvals/{id}"))
            .header("content-type", "application/json")
            .body(json_body(&json!({"approve": true})))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, outcome) = waiter.await.unwrap();
    assert_eq!(status, StatusCode::OK);
    let outcome: ApprovalOutcome = serde_json::from_value(outcome).unwrap();
    assert_eq!(outcome.status, ApprovalStatus::Approved);

    // Deciding twice is a 404, not a second decision.
    let (status, _) = send(
        &app,
        req("POST", &format!("/api/approvals/{id}"))
            .header("content-type", "application/json")
            .body(json_body(&json!({"approve": false})))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        state.store().approvals(Some("approved"), 10).unwrap().len(),
        1
    );
}

#[tokio::test]
async fn approvals_time_out() {
    let (state, app) = app();
    let body = serde_json::to_value(approval_request(1)).unwrap();
    let (_, outcome) = send(
        &app,
        req("POST", "/api/approvals")
            .header("content-type", "application/json")
            .body(json_body(&body))
            .unwrap(),
    )
    .await;
    assert_eq!(outcome["status"], json!("timeout"));
    assert!(state.pending().is_empty());
    assert_eq!(
        state.store().approvals(Some("timeout"), 10).unwrap().len(),
        1
    );
}

#[tokio::test]
async fn policy_test_endpoint_evaluates() {
    let (_, app) = app();
    let dir = std::env::temp_dir().join(format!("actward-policy-test-{}", std::process::id()));
    std::fs::create_dir_all(dir.join(".actward")).unwrap();
    std::fs::write(
        dir.join(".actward/policy.yaml"),
        "rules:\n  - id: no-env\n    decision: deny\n    match: { args_any: '**/.env' }\n",
    )
    .unwrap();
    let body = json!({
        "cwd": dir.to_string_lossy(),
        "source": "builtin",
        "tool": "Read",
        "args": {"file_path": "/x/.env"}
    });
    let (status, v) = send(
        &app,
        req("POST", "/api/policy/test")
            .header("content-type", "application/json")
            .body(json_body(&body))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["evaluation"]["decision"], json!("deny"));
    assert_eq!(v["deciding_rule"], json!("no-env"));
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn revoking_an_unknown_grant_is_not_found() {
    let (_, app) = app();
    let dir = std::env::temp_dir().join(format!("actward-revoke-test-{}", std::process::id()));
    let uri = format!(
        "/api/policy/grants/no-such-grant?cwd={}",
        dir.to_string_lossy().replace('\\', "/").replace(' ', "%20")
    );
    let (status, v) = send(&app, req("DELETE", &uri).body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{v}");
    assert!(
        v["error"].as_str().unwrap().contains("no-such-grant"),
        "{v}"
    );
}

#[tokio::test]
async fn serves_dashboard_for_unknown_paths() {
    let (_, app) = app();
    let r = Request::get("/sessions/abc")
        .header("host", format!("127.0.0.1:{PORT}"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(r).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        resp.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
}
