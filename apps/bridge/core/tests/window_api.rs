//! The local API as the window uses it (ADR 011): status with the engine, and CORS that lets
//! only the window's own origins call it — never a web page open in a browser.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use calotype_bridge_core::config::BridgeConfig;
use calotype_bridge_core::db::Db;
use calotype_bridge_core::engine::Engine;
use calotype_bridge_core::local::LocalEngine;
use calotype_bridge_core::{server, AppState};
use calotype_models::features::NoFaces;
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

const TOKEN: &str = "test-token";

fn state(dir: &std::path::Path) -> Arc<AppState> {
    let config = BridgeConfig {
        port: 0,
        token: TOKEN.into(),
        api_base_url: "http://127.0.0.1:9".into(),
        automation: false,
        install_presets: false,
        engine: "local".into(),
    };
    let engine = Engine::Local(LocalEngine::in_memory(Arc::new(NoFaces)).unwrap());
    Arc::new(AppState::with_engine(
        dir.to_path_buf(),
        config,
        Db::open_in_memory().unwrap(),
        engine,
    ))
}

#[tokio::test]
async fn status_names_the_engine() {
    let dir = tempfile::tempdir().unwrap();
    let req = Request::get("/v1/status")
        .header("x-calotype-token", TOKEN)
        .body(Body::empty())
        .unwrap();
    let resp = server::router(state(dir.path()))
        .oneshot(req)
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["engine"], "local");
    assert_eq!(body["api_reachable"], true);

    // Without the token: refused, also for the window.
    let req = Request::get("/v1/status").body(Body::empty()).unwrap();
    let resp = server::router(state(dir.path()))
        .oneshot(req)
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

async fn preflight(origin: &str) -> Option<String> {
    let dir = tempfile::tempdir().unwrap();
    let req = Request::builder()
        .method("OPTIONS")
        .uri("/v1/profiles")
        .header("origin", origin)
        .header("access-control-request-method", "PATCH")
        .header(
            "access-control-request-headers",
            "x-calotype-token,content-type",
        )
        .body(Body::empty())
        .unwrap();
    let resp = server::router(state(dir.path()))
        .oneshot(req)
        .await
        .unwrap();
    resp.headers()
        .get("access-control-allow-origin")
        .map(|v| v.to_str().unwrap().to_owned())
}

#[tokio::test]
async fn only_the_window_may_call_from_a_webview() {
    for origin in server::WINDOW_ORIGINS {
        assert_eq!(preflight(origin).await.as_deref(), Some(origin));
    }
    assert_eq!(preflight("https://example.com").await, None);
}
