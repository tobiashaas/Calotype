//! The Rust edit pipeline answers like the Python reference: every case of the frozen fixtures
//! in `tools/parity/fixtures` (written by `tools/parity/generate.py`).

use std::path::PathBuf;

use calotype_edit::compose::{compose, ComposeOptions};
use calotype_edit::edits::{edited_photos, keeps_as_shot, training_target, unchanged_since};
use calotype_edit::masks::shared_masks;
use calotype_edit::sliders::{from_lightroom, to_lightroom, FormatType, Sliders};
use calotype_edit::style::{apply_preset, apply_style, shared_style};
use calotype_edit::Settings;
use serde_json::Value;

fn fixture(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../tools/parity/fixtures")
        .join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).expect("fixture is JSON")
}

fn cases(name: &str) -> Vec<Value> {
    fixture(name)["cases"].as_array().expect("cases").clone()
}

fn format(case: &Value) -> FormatType {
    serde_json::from_value(case["format"].clone()).expect("format")
}

fn settings(v: &Value) -> Settings {
    v.as_object().cloned().unwrap_or_default()
}

fn sliders(v: &Value) -> Sliders {
    v.as_object()
        .expect("object")
        .iter()
        .filter_map(|(k, v)| v.as_f64().map(|x| (k.clone(), x)))
        .collect()
}

/// Same JSON, numbers equal within `tol`.
fn assert_close(got: &Value, want: &Value, tol: f64, path: &str) {
    match (got, want) {
        (Value::Object(a), Value::Object(b)) => {
            let mut ka: Vec<_> = a.keys().collect();
            let mut kb: Vec<_> = b.keys().collect();
            ka.sort();
            kb.sort();
            assert_eq!(ka, kb, "{path}: keys");
            for k in a.keys() {
                assert_close(&a[k], &b[k], tol, &format!("{path}.{k}"));
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            assert_eq!(a.len(), b.len(), "{path}: length");
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                assert_close(x, y, tol, &format!("{path}[{i}]"));
            }
        }
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            assert!(
                (a - b).abs() <= tol * b.abs().max(1.0),
                "{path}: {a} != {b}"
            );
        }
        _ => assert_eq!(got, want, "{path}"),
    }
}

#[test]
fn sliders_match_python() {
    let mut n = 0;
    for case in cases("sliders") {
        let fmt = format(&case);
        match case["fn"].as_str().unwrap() {
            "from_lightroom" => {
                let s = settings(&case["settings"]);
                let got = serde_json::to_value(from_lightroom(&s, fmt)).unwrap();
                assert_close(&got, &case["out"], 0.0, "from_lightroom");
                assert_eq!(
                    keeps_as_shot(&s, fmt),
                    case["keeps_as_shot"].as_bool().unwrap(),
                    "keeps_as_shot {s:?}"
                );
            }
            "to_lightroom" => {
                let got = Value::Object(to_lightroom(&sliders(&case["params"]), fmt));
                assert_close(&got, &case["out"], 0.0, "to_lightroom");
            }
            other => panic!("unknown fn {other}"),
        }
        n += 1;
    }
    assert_eq!(n, 18);
}

#[test]
fn edits_match_python() {
    let mut n = 0;
    for case in cases("edits") {
        let fmt = format(&case);
        match case["fn"].as_str().unwrap() {
            "edited_photos" => {
                let list: Vec<Settings> = case["settings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(settings)
                    .collect();
                let got = serde_json::to_value(edited_photos(&list, fmt)).unwrap();
                assert_eq!(got, case["out"], "edited_photos");
            }
            "training_target" => {
                let untouched = settings(&case["untouched"]);
                let t = training_target(&settings(&case["settings"]), fmt, Some(&untouched));
                assert_close(
                    &serde_json::to_value(&t.sliders).unwrap(),
                    &case["sliders"],
                    0.0,
                    "training_target",
                );
                assert_eq!(t.as_shot, case["as_shot"].as_bool().unwrap());
            }
            "unchanged_since" => {
                let earlier: Vec<Settings> = case["earlier"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(settings)
                    .collect();
                let got = unchanged_since(
                    &settings(&case["applied"]),
                    &settings(&case["current"]),
                    fmt,
                    &earlier,
                );
                assert_eq!(
                    got,
                    case["out"].as_bool().unwrap(),
                    "unchanged_since {case}"
                );
            }
            other => panic!("unknown fn {other}"),
        }
        n += 1;
    }
    assert_eq!(n, 16);
}

fn settings_list(v: &Value) -> Vec<Settings> {
    v.as_array().unwrap().iter().map(settings).collect()
}

#[test]
fn style_masks_and_compose_match_python() {
    let mut n = 0;
    for case in cases("style") {
        let got = match case["fn"].as_str().unwrap() {
            "shared_style" => Value::Object(shared_style(&settings_list(&case["settings"]), 0.5)),
            "shared_masks" => {
                serde_json::to_value(shared_masks(&settings_list(&case["settings"]), 0.5)).unwrap()
            }
            "apply_style" => Value::Object(apply_style(
                &settings(&case["predicted"]),
                Some(&settings(&case["preset"])),
            )),
            "apply_preset" => Value::Object(apply_preset(
                &settings(&case["predicted"]),
                Some(&settings(&case["preset"])),
            )),
            "compose" => {
                let kw = &case["kwargs"];
                let opt = |k: &str| kw.get(k).map(settings);
                let (preset, shoot_look, crop, own) = (
                    opt("preset"),
                    opt("shoot_look"),
                    opt("crop"),
                    opt("own_settings"),
                );
                let c = compose(
                    &sliders(&case["predicted"]),
                    format(&case),
                    &ComposeOptions {
                        preset: preset.as_ref(),
                        chosen_look: kw["chosen_look"].as_bool().unwrap_or(false),
                        shoot_look: shoot_look.as_ref(),
                        crop: crop.as_ref(),
                        own_settings: own.as_ref(),
                    },
                );
                assert_eq!(
                    c.kept_crop,
                    case["kept_crop"].as_bool().unwrap(),
                    "kept_crop {kw}"
                );
                assert_close(
                    &Value::Object(c.settings),
                    &case["settings"],
                    1e-12,
                    "compose",
                );
                n += 1;
                continue;
            }
            other => panic!("unknown fn {other}"),
        };
        assert_close(&got, &case["out"], 1e-12, case["fn"].as_str().unwrap());
        n += 1;
    }
    assert_eq!(n, 10);
}
