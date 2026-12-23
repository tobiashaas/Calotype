//! The local engine end to end through the Bridge, the way the plugin uses it (ADR 008 / 013):
//! register photos, train a profile, apply it, retrain without learning from Calotype's own
//! results, rename and delete the profile — no server.

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use calotype_bridge_core::config::BridgeConfig;
use calotype_bridge_core::db::Db;
use calotype_bridge_core::engine::Engine;
use calotype_bridge_core::local::LocalEngine;
use calotype_bridge_core::{outbox, server, AppState};
use calotype_models::features::NoFaces;
use http_body_util::BodyExt;
use serde_json::{json, Value};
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

async fn call(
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

/// A preview whose colour and brightness depend on `i`, so the features differ per photo.
fn write_jpeg(path: &std::path::Path, i: u32) {
    let img = image::RgbImage::from_fn(300, 200, |x, y| {
        let base = 40 + (i * 13) % 160;
        image::Rgb([
            (base + x / 4) as u8,
            (base / 2 + y / 3) as u8,
            (200 - base / 2) as u8,
        ])
    });
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Jpeg)
        .unwrap();
    std::fs::write(path, out).unwrap();
}

/// The photographer's settings of photo `i`: exposure and white balance follow the picture, the
/// recipe (contrast −36) is the same everywhere, highlights −100 is the import preset's.
fn edited(i: u32) -> Value {
    json!({
        "WhiteBalance": "Custom",
        "Temperature": 4800 + 40 * i,
        "Tint": 5,
        "Exposure2012": 0.1 * f64::from(i % 7),
        "Contrast2012": -36,
        "Highlights2012": -100,
        "Shadows2012": 20 + i % 5,
    })
}

async fn register(st: &Arc<AppState>, dir: &std::path::Path, i: u32, settings: Value) {
    let path = dir.join(format!("IMG_{i:04}.jpg"));
    if !path.exists() {
        write_jpeg(&path, i);
    }
    let (s, _) = call(
        st,
        "POST",
        "/v1/photos",
        Some(json!({
            "schema_version": "bridge-photo-v1",
            "lr_catalog_uuid": format!("lr-{i}"),
            "file_path": path.display().to_string(),
            "lr_develop_settings": settings,
            "exif_snapshot": {"date_time_original": format!("2026-06-14T15:{:02}:00", i % 60)},
        })),
    )
    .await;
    assert_eq!(s, StatusCode::ACCEPTED);
}

/// Run the outbox until the job ends; returns the Bridge's job state.
async fn finish(st: &Arc<AppState>, job: &Value) -> Value {
    let id = job["job_id"].as_str().unwrap();
    for _ in 0..600 {
        outbox::tick(st).await;
        let (_, state) = call(st, "GET", &format!("/v1/jobs/{id}"), None).await;
        if matches!(state["status"].as_str(), Some("completed" | "failed")) {
            return state;
        }
        st.db().retry_all_now().unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("job {id} did not end");
}

fn uuids(range: std::ops::Range<u32>) -> Value {
    json!(range.map(|i| format!("lr-{i}")).collect::<Vec<_>>())
}

fn train_body(range: std::ops::Range<u32>, extra: Value) -> Value {
    let mut body = json!({
        "schema_version": "bridge-train-v1",
        "profile_name": "Hochzeit",
        "genre": "wedding",
        "format_type": "raw",
        "color_type": "color",
        "lr_catalog_uuids": uuids(range),
        "untouched": {"Highlights2012": -100},
    });
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    body
}

#[tokio::test(flavor = "multi_thread")]
async fn train_apply_and_retrain_without_a_server() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(dir.path());
    for i in 0..20 {
        register(&st, dir.path(), i, edited(i)).await;
    }

    // Train on the first 16 edited photos.
    let (s, job) = call(
        &st,
        "POST",
        "/v1/jobs/train",
        Some(train_body(0..16, json!({}))),
    )
    .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let done = finish(&st, &job).await;
    assert_eq!(done["status"], "completed", "{done}");
    let profile = done["profile_id"].as_str().unwrap().to_owned();
    let (_, list) = call(&st, "GET", "/v1/profiles", None).await;
    let p = &list.as_array().unwrap()[0];
    assert_eq!(
        (p["profile_id"].as_str(), p["status"].as_str()),
        (Some(profile.as_str()), Some("ready"))
    );
    assert_eq!(p["name"], "Hochzeit");

    // Apply it to four fresh photos.
    for i in 16..20 {
        register(
            &st,
            dir.path(),
            i,
            json!({"WhiteBalance": "As Shot", "Temperature": 5600}),
        )
        .await;
    }
    let (s, job) = call(
        &st,
        "POST",
        "/v1/jobs/edit",
        Some(json!({"schema_version": "bridge-edit-v1", "profile_id": profile, "lr_catalog_uuids": uuids(16..20)})),
    )
    .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let done = finish(&st, &job).await;
    assert_eq!(done["status"], "completed", "{done}");
    let results = done["results"].as_array().unwrap();
    assert_eq!(results.len(), 4);
    for r in results {
        let lr = &r["lr_settings"];
        assert!(r["lr_catalog_uuid"].as_str().unwrap().starts_with("lr-1"));
        assert_eq!(lr["Contrast2012"], -36.0, "the recipe stays: {lr}");
        assert!(
            lr["Exposure2012"].is_number() && lr["Temperature"].is_number(),
            "{lr}"
        );
    }

    // The photographer leaves Calotype's results as they are: a new profile trained only on
    // them learns nothing (no self-learning) …
    for r in results {
        let i: u32 = r["lr_catalog_uuid"].as_str().unwrap()[3..].parse().unwrap();
        register(&st, dir.path(), i, r["lr_settings"].clone()).await;
    }
    let (_, job) = call(
        &st,
        "POST",
        "/v1/jobs/train",
        Some(train_body(16..20, json!({}))),
    )
    .await;
    let done = finish(&st, &job).await;
    assert_eq!(
        (done["status"].as_str(), done["failure_code"].as_str()),
        (Some("failed"), Some("too_few_photos")),
        "{done}"
    );
    // … unless they are accepted.
    let (_, job) = call(
        &st,
        "POST",
        "/v1/jobs/train",
        Some(train_body(
            16..20,
            json!({"accepted_lr_catalog_uuids": uuids(16..20)}),
        )),
    )
    .await;
    assert_eq!(finish(&st, &job).await["status"], "completed");

    // Retraining the first profile merges its earlier photos; it stays ready and keeps its id.
    let (_, job) = call(
        &st,
        "POST",
        "/v1/jobs/train",
        Some(train_body(
            16..20,
            json!({"profile_id": profile, "accepted_lr_catalog_uuids": uuids(16..18)}),
        )),
    )
    .await;
    let done = finish(&st, &job).await;
    assert_eq!(
        (done["status"].as_str(), done["profile_id"].as_str()),
        (Some("completed"), Some(profile.as_str()))
    );
    let (_, list) = call(&st, "GET", "/v1/profiles", None).await;
    let first = list
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["profile_id"] == profile.as_str())
        .unwrap();
    assert_eq!(
        (first["status"].as_str(), first["version"].as_i64()),
        (Some("ready"), Some(2))
    );

    // Rename and delete, as the plugin's "Manage profiles" does.
    let (s, renamed) = call(
        &st,
        "PATCH",
        &format!("/v1/profiles/{profile}"),
        Some(json!({"schema_version": "profile-update-v1", "name": "Hochzeit matt"})),
    )
    .await;
    assert_eq!(
        (s, renamed["name"].as_str()),
        (StatusCode::OK, Some("Hochzeit matt"))
    );
    let (s, _) = call(&st, "DELETE", &format!("/v1/profiles/{profile}"), None).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (_, list) = call(&st, "GET", "/v1/profiles", None).await;
    assert!(list
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["profile_id"] != profile.as_str()));
}

#[tokio::test(flavor = "multi_thread")]
async fn culling_is_refused_with_a_code() {
    let dir = tempfile::tempdir().unwrap();
    let st = state(dir.path());
    register(&st, dir.path(), 1, edited(1)).await;
    let (s, job) = call(
        &st,
        "POST",
        "/v1/jobs/cull",
        Some(json!({"schema_version": "bridge-cull-v1", "lr_catalog_uuids": ["lr-1"]})),
    )
    .await;
    assert_eq!(s, StatusCode::ACCEPTED);
    let done = finish(&st, &job).await;
    assert_eq!(
        (done["status"].as_str(), done["failure_code"].as_str()),
        (Some("failed"), Some("not_supported"))
    );
}

/// A Shoot in a folder on disk (ADR 014), through the same seam as a Lightroom one: added,
/// read with every Photo's state, applied by the Bridge (which writes the sidecars itself and
/// keeps the ones of before), and undone.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_shoot_is_applied_and_undone_by_the_bridge() {
    use calotype_bridge_core::xmp;
    let dir = tempfile::tempdir().unwrap();
    let st = state(dir.path());
    let shoot = dir.path().join("2026-06-14 Wedding");
    std::fs::create_dir_all(&shoot).unwrap();
    // Six of the photographer's own edits (one with a German colour label), four untouched.
    for i in 0..10u32 {
        let raw = shoot.join(format!("IMG_{i:04}.dng"));
        // The camera preview a RAW embeds (large enough to count as one).
        let img = image::RgbImage::from_fn(480, 320, |x, y| {
            let base = 40 + (i * 13) % 160;
            image::Rgb([
                (base + x / 8) as u8,
                (base / 2 + y / 4) as u8,
                (200 - base / 2) as u8,
            ])
        });
        let mut jpeg = Vec::new();
        img.write_to(&mut Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
            .unwrap();
        std::fs::write(&raw, jpeg).unwrap();
        if i < 6 {
            let settings = edited(i).as_object().unwrap().clone();
            let mut sidecar =
                xmp::new_sidecar(&settings, "x").replace("    calotype:Profile=\"x\"\n", "");
            if i == 0 {
                sidecar =
                    sidecar.replacen("<rdf:Description", "<rdf:Description xmp:Label=\"Grün\"", 1);
            }
            std::fs::write(xmp::sidecar_path(&raw), sidecar).unwrap();
        }
    }
    let path = shoot.display().to_string();
    let body = |extra: Value| {
        let mut b = json!({ "path": path });
        b.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        Some(b)
    };

    // Not added yet: it would be looked for in Lightroom.
    let (s, r) = call(&st, "POST", "/v1/shoots/apply", body(json!({}))).await;
    assert_eq!(
        (s, r["code"].as_str()),
        (StatusCode::CONFLICT, Some("not_a_folder_shoot"))
    );
    let (s, _) = call(&st, "POST", "/v1/shoots", body(json!({}))).await;
    assert_eq!(s, StatusCode::CREATED);
    let (_, list) = call(&st, "GET", "/v1/shoots", None).await;
    assert_eq!(list["folders"], json!([path]));

    let uri = format!("/v1/shoots/photos?path={}", path.replace(' ', "%20"));
    let (s, read) = call(&st, "GET", &uri, None).await;
    assert_eq!(s, StatusCode::OK, "{read}");
    let photos = read["photos"].as_array().unwrap();
    assert_eq!(photos.len(), 10);
    assert_eq!(photos[0]["name"], "IMG_0000.dng");
    assert_eq!(
        photos[0]["label"], "green",
        "the label's text as its colour"
    );
    assert!(photos.iter().all(|p| p["state"] == "open"));

    // No profile: the Shoot's own edits set the look for the four untouched Photos.
    let (s, job) = call(&st, "POST", "/v1/shoots/apply", body(json!({}))).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{job}");
    let done = finish(&st, &job).await;
    assert_eq!(done["status"], "completed", "{done}");
    for i in 0..10u32 {
        let sidecar = xmp::sidecar_path(&shoot.join(format!("IMG_{i:04}.dng")));
        let text = std::fs::read_to_string(&sidecar).unwrap();
        assert_eq!(
            xmp::calotype_profile(&text).as_deref(),
            (i >= 6).then_some("own edits"),
            "photo {i}: only the targets are written"
        );
    }
    let (_, read) = call(&st, "GET", &uri, None).await;
    let states: Vec<&str> = read["photos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["state"].as_str().unwrap())
        .collect();
    assert_eq!(&states[6..], ["applied"; 4], "{states:?}");

    let (s, undone) = call(&st, "POST", "/v1/shoots/undo", body(json!({}))).await;
    assert_eq!((s, &undone["restored"]), (StatusCode::OK, &json!(4)));
    assert!(!xmp::sidecar_path(&shoot.join("IMG_0009.dng")).exists());
    assert!(
        xmp::sidecar_path(&shoot.join("IMG_0000.dng")).exists(),
        "an Example stays"
    );
}
