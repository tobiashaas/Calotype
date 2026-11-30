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

async fn send(
    st: &Arc<AppState>,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .header("x-calotype-token", TOKEN)
        .body(
            body.map(|b| Body::from(b.to_string()))
                .unwrap_or_else(Body::empty),
        )
        .unwrap();
    let resp = server::router(st.clone()).oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn the_window_reaches_lightroom_through_the_plugin_channel() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(dir.path());
    let folders = serde_json::json!({ "command": "folders", "args": {} });

    // Lightroom not there yet: nothing would pick the command up.
    let (code, _) = send(&st, "POST", "/v1/plugin/commands", Some(folders.clone())).await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        send(&st, "GET", "/v1/status", None).await.1["lightroom"],
        false
    );

    // The plugin polls (always, not only in test mode).
    let (code, _) = send(&st, "GET", "/v1/plugin/next", None).await;
    assert_eq!(code, StatusCode::NO_CONTENT);
    assert_eq!(
        send(&st, "GET", "/v1/status", None).await.1["lightroom"],
        true
    );

    // Test commands stay off without automation; the window's commands go through.
    let write = serde_json::json!({ "command": "set_develop_settings", "args": {} });
    let (code, _) = send(&st, "POST", "/v1/plugin/commands", Some(write)).await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    let (code, cmd) = send(&st, "POST", "/v1/plugin/commands", Some(folders)).await;
    assert_eq!(code, StatusCode::ACCEPTED);
    let id = cmd["id"].as_u64().unwrap();

    let (_, next) = send(&st, "GET", "/v1/plugin/next", None).await;
    assert_eq!(
        (next["id"].as_u64(), next["command"].as_str()),
        (Some(id), Some("folders"))
    );
    let result = serde_json::json!({ "ok": true, "result": { "folders": [] } });
    let (code, _) = send(
        &st,
        "POST",
        &format!("/v1/plugin/commands/{id}/result"),
        Some(result),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let (_, done) = send(&st, "GET", &format!("/v1/plugin/commands/{id}"), None).await;
    assert_eq!(
        (done["status"].as_str(), done["ok"].as_bool()),
        (Some("done"), Some(true))
    );
}

#[tokio::test]
async fn a_shoot_s_photos_are_open_applied_or_corrected() {
    let dir = tempfile::tempdir().unwrap();
    let local = LocalEngine::in_memory(Arc::new(NoFaces)).unwrap();
    let applied =
        serde_json::json!({ "Exposure2012": 0.35, "Contrast2012": -20, "WhiteBalance": "As Shot" });
    for uuid in ["kept", "moved"] {
        local
            .store()
            .add_result("job-1", uuid, Some("profile-1"), &applied)
            .unwrap();
    }
    let config = BridgeConfig {
        port: 0,
        token: TOKEN.into(),
        api_base_url: "http://127.0.0.1:9".into(),
        automation: false,
        install_presets: false,
        engine: "local".into(),
    };
    let st = Arc::new(AppState::with_engine(
        dir.path().to_path_buf(),
        config,
        Db::open_in_memory().unwrap(),
        Engine::Local(local),
    ));
    let body = serde_json::json!({ "photos": [
        { "uuid": "new", "format_type": "raw", "settings": { "Exposure2012": 0 } },
        { "uuid": "kept", "format_type": "raw",
          "settings": { "Exposure2012": 0.35, "Contrast2012": -20, "WhiteBalance": "As Shot" } },
        { "uuid": "moved", "format_type": "raw",
          "settings": { "Exposure2012": 0.8, "Contrast2012": -20, "WhiteBalance": "As Shot" } },
    ]});
    let (code, r) = send(&st, "POST", "/v1/photos/states", Some(body)).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(r["states"]["new"], "open");
    assert_eq!(r["states"]["kept"], "applied");
    assert_eq!(r["states"]["moved"], "corrected");
    assert_eq!(r["profiles"]["kept"], "profile-1");
    assert!(r["profiles"].get("new").is_none(), "no result, no profile");
}

#[tokio::test]
async fn a_batch_of_thumbnails_fits_through_the_channel() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(dir.path());
    send(&st, "GET", "/v1/plugin/next", None).await;
    let cmd = serde_json::json!({ "command": "thumbnails", "args": { "uuids": ["a"] } });
    let (_, sent) = send(&st, "POST", "/v1/plugin/commands", Some(cmd)).await;
    let id = sent["id"].as_u64().unwrap();
    send(&st, "GET", "/v1/plugin/next", None).await;
    // 24 previews of ~100 KB as base64: well over axum's 2 MB default.
    let big = "A".repeat(3_500_000);
    let result = serde_json::json!({ "ok": true, "result": { "thumbnails": { "a": big } } });
    let (code, _) = send(
        &st,
        "POST",
        &format!("/v1/plugin/commands/{id}/result"),
        Some(result),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
}

fn photo(uuid: &str) -> Value {
    serde_json::json!({
        "schema_version": "bridge-photo-v1", "lr_catalog_uuid": uuid, "file_path": format!("D:/{uuid}.cr3"),
        "exif_snapshot": {}, "lr_develop_settings": { "Exposure2012": 0.2 }, "lr_metadata": {},
    })
}

#[tokio::test]
async fn photos_register_in_batches() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(dir.path());
    let batch = serde_json::json!({
        "schema_version": "bridge-photo-batch-v1",
        "photos": [photo("a"), photo("b"), photo("c")],
    });
    let (code, r) = send(&st, "POST", "/v1/photos/batch", Some(batch)).await;
    assert_eq!(code, StatusCode::ACCEPTED);
    assert_eq!(r["photos"].as_array().unwrap().len(), 3);
    assert_eq!(r["photos"][1]["lr_catalog_uuid"], "b");
    assert_eq!(
        send(&st, "GET", "/v1/photos/c", None).await.0,
        StatusCode::OK
    );

    // One invalid photo refuses the whole batch, before anything is stored.
    let mut bad = photo("e");
    bad["file_path"] = "".into();
    let batch = serde_json::json!({
        "schema_version": "bridge-photo-batch-v1", "photos": [photo("d"), bad],
    });
    let (code, r) = send(&st, "POST", "/v1/photos/batch", Some(batch)).await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(r["error"].as_str().unwrap().contains("photo 1"));
    assert_eq!(
        send(&st, "GET", "/v1/photos/d", None).await.0,
        StatusCode::NOT_FOUND
    );
}
