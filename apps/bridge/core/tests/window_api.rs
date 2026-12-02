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

/// A Bridge on the local engine with a ready profile (marker: green label) and Calotype's
/// results for some photos, and a stand-in plugin answering `folder_photos`.
fn shoot_fixture(dir: &std::path::Path) -> Arc<AppState> {
    let local = LocalEngine::in_memory(Arc::new(NoFaces)).unwrap();
    local
        .store()
        .import_profile(&calotype_bridge_core::local_store::StoredProfile {
            id: "profile-1".into(),
            name: "Wedding".into(),
            genre: "wedding".into(),
            format_type: "raw".into(),
            color_type: "color".into(),
            status: "ready".into(),
            version: 1,
            model: None,
            base_preset: serde_json::json!({}),
            retouch: serde_json::json!({}),
            accepted_marker: Some(serde_json::json!({ "kind": "label", "value": "green" })),
            failure_reason: None,
            deleted: false,
        })
        .unwrap();
    let applied =
        serde_json::json!({ "Exposure2012": 0.35, "Contrast2012": -20, "WhiteBalance": "As Shot" });
    for uuid in ["kept", "kept-green", "moved"] {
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
        dir.to_path_buf(),
        config,
        Db::open_in_memory().unwrap(),
        Engine::Local(local),
    ));
    st.automation.next(); // the plugin is there
    let plugin = st.clone();
    tokio::spawn(async move {
        loop {
            if let Some(cmd) = plugin.automation.next() {
                assert_eq!(cmd.command, "folder_photos");
                let keys: Vec<&str> = cmd.args["keys"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|k| k.as_str())
                    .collect();
                assert!(keys.contains(&"Exposure2012") && keys.contains(&"WhiteBalance"));
                let calotype = serde_json::json!({ "Exposure2012": 0.35, "Contrast2012": -20, "WhiteBalance": "As Shot" });
                let photos = serde_json::json!([
                    { "uuid": "new", "name": "1.CR3", "format_type": "raw", "label": "none",
                      "settings": { "Exposure2012": 0.5 } },
                    { "uuid": "kept", "name": "2.CR3", "format_type": "raw", "label": "red", "settings": calotype },
                    { "uuid": "kept-green", "name": "3.CR3", "format_type": "raw", "label": "green", "settings": calotype },
                    { "uuid": "moved", "name": "4.CR3", "format_type": "raw",
                      "settings": { "Exposure2012": 0.8, "Contrast2012": -20, "WhiteBalance": "As Shot" } },
                    { "uuid": "empty", "name": "5.CR3", "format_type": "raw", "settings": {} },
                    { "uuid": "video", "name": "6.MP4", "settings": {} },
                ]);
                // Asked for the full Photo, the plugin adds file, EXIF and all settings.
                let mut photos = photos;
                if cmd.args["full"] == true {
                    for p in photos.as_array_mut().unwrap() {
                        let name = p["name"].as_str().unwrap().to_owned();
                        p["develop_settings"] = p["settings"].clone();
                        p["exif_snapshot"] = serde_json::json!({ "iso": 400 });
                        if name != "1.CR3" {
                            p["file_path"] = serde_json::json!(format!("D:/Shoot/{name}"));
                        }
                    }
                }
                plugin
                    .automation
                    .finish(cmd.id, true, serde_json::json!({ "photos": photos }));
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    });
    st
}

#[tokio::test]
async fn the_bridge_reads_a_shoot_and_tells_each_photo_s_state() {
    let dir = tempfile::tempdir().unwrap();
    let st = shoot_fixture(dir.path());
    let (code, r) = send(&st, "GET", "/v1/shoots/photos?path=D:/Shoot", None).await;
    assert_eq!(code, StatusCode::OK, "{r}");
    let state: std::collections::HashMap<&str, &str> = r["photos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["uuid"].as_str().unwrap(), p["state"].as_str().unwrap()))
        .collect();
    assert_eq!(state["new"], "open");
    assert_eq!(state["kept"], "applied");
    assert_eq!(
        state["kept-green"], "accepted",
        "the profile's marker, decided in Rust"
    );
    assert_eq!(state["moved"], "corrected");
    assert_eq!(state["video"], "unsupported");
    assert_eq!(
        r["photos"][0]["label"],
        Value::Null,
        "no label instead of none"
    );
    assert!(
        r["photos"][0].get("settings").is_none(),
        "settings stay in the Bridge"
    );
}

#[tokio::test]
async fn the_learning_plan_says_what_teaches_and_why_not() {
    let dir = tempfile::tempdir().unwrap();
    let st = shoot_fixture(dir.path());
    let (code, plan) = send(
        &st,
        "GET",
        "/v1/shoots/plan?path=D:/Shoot&profile_id=profile-1",
        None,
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{plan}");
    let skip: std::collections::HashMap<&str, Value> = plan["photos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["uuid"].as_str().unwrap(), p["skip"].clone()))
        .collect();
    assert_eq!(skip["new"], Value::Null);
    assert_eq!(skip["moved"], Value::Null, "a Correction teaches");
    assert_eq!(skip["kept-green"], Value::Null, "an Accepted photo teaches");
    assert_eq!(skip["kept"], "still_calotypes");
    assert_eq!(
        skip["empty"],
        Value::Null,
        "never edited: teaches the defaults, as in Python"
    );
    assert_eq!(skip["video"], "other_format");
    assert_eq!(plan["learns"], 4);

    let (code, r) = send(
        &st,
        "GET",
        "/v1/shoots/plan?path=D:/Shoot&profile_id=nope",
        None,
    )
    .await;
    assert_eq!(
        (code, r["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("profile_not_found"))
    );
}

/// Finish is one operation of the Bridge: one read of the Shoot gives the plan and the train
/// job over exactly the Photos that teach; the Finish is kept.
#[tokio::test]
async fn finishing_a_shoot_trains_from_its_learning_plan() {
    let dir = tempfile::tempdir().unwrap();
    let st = shoot_fixture(dir.path());
    let (code, r) = send(
        &st,
        "POST",
        "/v1/shoots/finish",
        Some(serde_json::json!({ "path": "D:/Shoot", "profile_id": "profile-1" })),
    )
    .await;
    assert_eq!(code, StatusCode::ACCEPTED, "{r}");
    assert_eq!(r["plan"]["learns"], 4);
    let job = st.db().job(r["job_id"].as_str().unwrap()).unwrap().unwrap();
    assert_eq!(job.kind, "train");
    // "new" teaches but has no file in this Workspace answer: it cannot be prepared.
    assert_eq!(job.lr_catalog_uuids, vec!["kept-green", "moved", "empty"]);
    assert_eq!(job.request["profile_id"], "profile-1");
    assert_eq!(
        job.request["accepted_lr_catalog_uuids"],
        serde_json::json!(["kept-green"]),
        "the Marker's photos are Accepted"
    );
    assert_eq!(r["learned"], 3);
    let photo = st.db().photo("moved").unwrap().unwrap();
    assert_eq!(photo.file_path, "D:/Shoot/4.CR3");
    assert_eq!(photo.lr_develop_settings["Exposure2012"], 0.8);

    let (_, shoot) = send(&st, "GET", "/v1/shoots/photos?path=D:/Shoot", None).await;
    assert_eq!(shoot["finished"]["profile_id"], "profile-1");
    let (_, all) = send(&st, "GET", "/v1/shoots/finished", None).await;
    assert_eq!(all["finished"][0]["path"], "D:/Shoot");

    let (code, r) = send(
        &st,
        "POST",
        "/v1/shoots/finish",
        Some(serde_json::json!({ "path": "D:/Shoot", "profile_id": "nope" })),
    )
    .await;
    assert_eq!(
        (code, r["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("profile_not_found"))
    );
}

#[tokio::test]
async fn without_lightroom_a_shoot_answers_with_a_code() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(dir.path());
    let (code, r) = send(&st, "GET", "/v1/shoots/photos?path=D:/Shoot", None).await;
    assert_eq!(
        (code, r["code"].as_str()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some("lightroom_not_connected")
        )
    );
}

#[tokio::test]
async fn training_takes_the_photos_carrying_the_marker_as_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(dir.path());
    for (uuid, meta) in [
        (
            "g",
            serde_json::json!({ "color_label": "green", "rating": 2 }),
        ),
        (
            "r",
            serde_json::json!({ "color_label": "red", "rating": 5 }),
        ),
        ("n", serde_json::json!({})),
    ] {
        let mut p = photo(uuid);
        p["lr_metadata"] = meta;
        assert_eq!(
            send(&st, "POST", "/v1/photos", Some(p)).await.0,
            StatusCode::ACCEPTED
        );
    }
    let train = |marker: Value, sent: Value| {
        serde_json::json!({
            "schema_version": "bridge-train-v1", "lr_catalog_uuids": ["g", "r", "n"],
            "profile_name": "P", "accepted_marker": marker, "accepted_lr_catalog_uuids": sent,
        })
    };
    let accepted = |st: &Arc<AppState>, job: &Value| {
        let row = st
            .db()
            .job(job["job_id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        let mut list: Vec<String> = row.request["accepted_lr_catalog_uuids"]
            .as_array()
            .map(|a| a.iter().map(|v| v.as_str().unwrap().to_owned()).collect())
            .unwrap_or_default();
        list.sort();
        list
    };

    let green = serde_json::json!({ "kind": "label", "value": "green" });
    let (code, job) = send(
        &st,
        "POST",
        "/v1/jobs/train",
        Some(train(green, Value::Null)),
    )
    .await;
    assert_eq!(code, StatusCode::ACCEPTED, "{job}");
    assert_eq!(accepted(&st, &job), vec!["g"]);

    let four = serde_json::json!({ "kind": "rating", "min": 4 });
    let (_, job) = send(
        &st,
        "POST",
        "/v1/jobs/train",
        Some(train(four, serde_json::json!(["n"]))),
    )
    .await;
    assert_eq!(
        accepted(&st, &job),
        vec!["n", "r"],
        "an older plugin's list joins"
    );

    let broken = serde_json::json!({ "kind": "rating" });
    let (code, r) = send(
        &st,
        "POST",
        "/v1/jobs/train",
        Some(train(broken, Value::Null)),
    )
    .await;
    assert_eq!(
        code,
        StatusCode::UNPROCESSABLE_ENTITY,
        "rating without min: {r}"
    );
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
