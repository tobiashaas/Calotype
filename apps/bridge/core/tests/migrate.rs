//! Taking the server's data over into the local engine (`calotype-migrate`, ADR 008): ids kept,
//! features computed in Rust, ready profiles retrained, Calotype's own results still guarding
//! against self-learning, failed and deleted profiles kept as they were.

use std::io::Cursor;
use std::sync::Arc;

use calotype_bridge_core::local::LocalEngine;
use calotype_bridge_core::migrate::{import, read_export};
use calotype_models::features::NoFaces;
use serde_json::{json, Value};

fn jpeg(i: u32) -> Vec<u8> {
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
    out
}

fn edited(i: u32) -> Value {
    json!({
        "WhiteBalance": "Custom",
        "Temperature": 4800 + 40 * i,
        "Tint": 5,
        "Exposure2012": 0.1 * f64::from(i % 7),
        "Contrast2012": -36,
        "Shadows2012": 20 + i % 5,
    })
}

const READY: &str = "11111111-1111-1111-1111-111111111111";
const FAILED: &str = "22222222-2222-2222-2222-222222222222";
const DELETED: &str = "33333333-3333-3333-3333-333333333333";

/// Six photos with previews and one without; photo 0 still holds Calotype's result.
fn write_export(dir: &std::path::Path) {
    std::fs::create_dir_all(dir.join("previews")).unwrap();
    let mut photos = Vec::new();
    for i in 0..6u32 {
        std::fs::write(dir.join(format!("previews/{i}.jpg")), jpeg(i)).unwrap();
        photos.push(json!({
            "uuid": format!("uuid-{i}"), "settings": edited(i),
            "exif": { "date_time_original": format!("2026-10-31T16:5{i}:00") },
            "preview": format!("previews/{i}.jpg"),
        }));
    }
    photos.push(json!({ "uuid": "uuid-none", "settings": edited(9), "exif": {}, "preview": null }));
    let profile = |id: &str, name: &str, status: &str, deleted: bool| {
        json!({
            "id": id, "name": name, "genre": "wedding", "format_type": "raw",
            "color_type": "color", "status": status, "version": 3,
            "base_preset": { "Clarity2012": 10 }, "retouch": {},
            "accepted_marker": { "kind": "label", "value": "green" },
            "failure_reason": if status == "failed" { json!("too few") } else { Value::Null },
            "deleted": deleted,
        })
    };
    let uuids: Vec<String> = (0..6).map(|i| format!("uuid-{i}")).collect();
    let export = json!({
        "schema_version": "server-export-v1",
        "profiles": [
            profile(READY, "Living", "ready", false),
            profile(FAILED, "Broken", "failed", false),
            profile(DELETED, "Gone", "ready", true),
        ],
        "train_jobs": [
            { "job_id": "j1", "profile_id": READY, "photos": uuids[..3],
              "untouched": { "Highlights2012": -100 }, "accepted": [] },
            { "job_id": "j2", "profile_id": READY, "photos": uuids,
              "untouched": {}, "accepted": [] },
            { "job_id": "j3", "profile_id": DELETED, "photos": uuids, "untouched": {}, "accepted": [] },
        ],
        "photos": photos,
        "edit_results": [
            { "job_id": "e1", "photo": "uuid-0", "profile_id": READY, "lr_settings": edited(0) },
        ],
    });
    std::fs::write(dir.join("export.json"), export.to_string()).unwrap();
}

#[test]
fn server_data_moves_into_the_local_engine() {
    let dir = tempfile::tempdir().unwrap();
    write_export(dir.path());
    let export = read_export(dir.path()).unwrap();
    let engine = LocalEngine::in_memory(Arc::new(NoFaces)).unwrap();

    let report = import(&engine, dir.path(), &export, true, &|_, _| {}).unwrap();
    assert_eq!(
        (report.profiles, report.train_jobs, report.edit_results),
        (3, 3, 1)
    );
    assert_eq!(report.photos, 6);
    assert_eq!(report.photos_skipped.len(), 1, "the photo without preview");
    assert_eq!(report.photos_skipped[0].0, "uuid-none");

    // Only the live ready profile is retrained — from its merged train jobs, without photo 0,
    // which still holds Calotype's result.
    assert_eq!(report.trained.len(), 1);
    assert_eq!(report.trained[0].1.status, "completed");

    let store = engine.store();
    let ready = store.profile(READY).unwrap().unwrap();
    assert_eq!(ready.status, "ready");
    assert!(ready.model.is_some());
    assert_eq!(ready.base_preset, json!({ "Clarity2012": 10 }));
    assert_eq!(
        ready.accepted_marker,
        Some(json!({ "kind": "label", "value": "green" }))
    );
    assert_eq!(store.train_jobs(READY).unwrap().len(), 2);
    assert_eq!(store.results_for_photo("uuid-0").unwrap().len(), 1);
    assert!(store.photo("uuid-3").unwrap().unwrap().vector.is_some());

    let failed = store.profile(FAILED).unwrap().unwrap();
    assert_eq!(
        (failed.status.as_str(), failed.model.is_none()),
        ("failed", true)
    );
    assert!(store.profile(DELETED).unwrap().unwrap().deleted);
    let listed: Vec<String> = store
        .profiles()
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(listed, vec![READY.to_owned(), FAILED.to_owned()]);
    drop(store);

    // Once only.
    let again = import(&engine, dir.path(), &export, false, &|_, _| {});
    assert!(again.unwrap_err().to_string().contains("already holds"));
}

#[test]
fn an_export_of_another_schema_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("export.json"),
        json!({ "schema_version": "server-export-v9", "profiles": [], "train_jobs": [],
                "photos": [], "edit_results": [] })
        .to_string(),
    )
    .unwrap();
    assert!(read_export(dir.path()).is_err());
}
