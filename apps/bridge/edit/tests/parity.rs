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

mod models {
    use super::*;
    use calotype_edit::models::{train, Model, Regressor, TrainingRow};

    fn vecs(v: &Value) -> Vec<Vec<f64>> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|r| {
                r.as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_f64().unwrap())
                    .collect()
            })
            .collect()
    }

    fn opt(v: &Value) -> Option<f64> {
        v.as_f64()
    }

    struct Train {
        vectors: Vec<Vec<f64>>,
        targets: Vec<Sliders>,
        as_shot: Vec<bool>,
        times: Vec<Option<f64>>,
    }

    fn train_data(case: &Value) -> Train {
        let t = &case["train"];
        Train {
            vectors: vecs(&t["vectors"]),
            targets: t["targets"]
                .as_array()
                .unwrap()
                .iter()
                .map(sliders)
                .collect(),
            as_shot: t["as_shot"]
                .as_array()
                .unwrap()
                .iter()
                .map(|b| b.as_bool().unwrap())
                .collect(),
            times: t["capture_times"]
                .as_array()
                .unwrap()
                .iter()
                .map(opt)
                .collect(),
        }
    }

    fn rows(t: &Train) -> Vec<TrainingRow<'_>> {
        (0..t.vectors.len())
            .map(|i| TrainingRow {
                vector: &t.vectors[i],
                target: &t.targets[i],
                as_shot: t.as_shot[i],
                capture_time: t.times[i],
            })
            .collect()
    }

    /// Predictions of `model` against Python's, with the white-balance decisions exactly.
    fn check_predictions(model: &Model, case: &Value, tol: f64) -> f64 {
        let tests = vecs(&case["test_vectors"]);
        let mut worst: f64 = 0.0;
        for p in case["predictions"].as_array().unwrap() {
            let v = &tests[p["vector_index"].as_u64().unwrap() as usize];
            let got = model
                .predict(v, opt(&p["as_shot_temp"]), opt(&p["capture_time"]))
                .unwrap();
            let want = sliders(&p["out"]);
            assert_eq!(
                got.keys().collect::<Vec<_>>(),
                want.keys().collect::<Vec<_>>(),
                "white-balance decision / sliders for {p}"
            );
            for (k, w) in &want {
                let rel = (got[k] - w).abs() / w.abs().max(1.0);
                worst = worst.max(rel);
                assert!(rel <= tol, "{k}: {} != {w} (rel {rel:e})", got[k]);
            }
        }
        worst
    }

    fn python_ridge(case: &Value) -> Model {
        let a = &case["artifact"];
        let num = |v: &Value| {
            v.as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_f64().unwrap())
                .collect::<Vec<_>>()
        };
        Model {
            regressor: Regressor::Ridge {
                mean: num(&a["scaler_mean"]),
                scale: num(&a["scaler_scale"]),
                coef: vecs(&a["coef"]),
                intercept: num(&a["intercept"]),
                untrained: serde_json::from_value(a["untrained"].clone()).unwrap(),
            },
            feature_version: "histstats-face-v2".into(),
            n_features: a["scaler_mean"].as_array().unwrap().len(),
            n_samples: a["n_samples"].as_u64().unwrap() as usize,
            constants: serde_json::from_value(a["constants"].clone()).unwrap(),
            as_shot_share: a["as_shot_share"].as_f64().unwrap(),
            as_shot_temp: opt(&a["as_shot_temp"]),
            own_wb_times: num(&a["own_wb_times"]),
        }
    }

    #[test]
    fn ridge_inference_and_white_balance_rule_match_python() {
        let case = &fixture("models")["ridge"];
        let worst = check_predictions(&python_ridge(case), case, 1e-5);
        eprintln!("ridge inference, worst relative difference {worst:e}");
    }

    #[test]
    fn ridge_training_matches_python() {
        let case = &fixture("models")["ridge"];
        let data = train_data(case);
        let model = train(&rows(&data), "histstats-face-v2").unwrap();
        let python = python_ridge(case);
        assert_eq!(model.constants, python.constants);
        assert_eq!(model.as_shot_share, python.as_shot_share);
        assert_eq!(model.as_shot_temp, python.as_shot_temp);
        assert_eq!(model.own_wb_times, python.own_wb_times);
        let worst = check_predictions(&model, case, 1e-5);
        eprintln!("ridge training, worst relative difference {worst:e}");
    }

    #[test]
    fn boosting_matches_python() {
        let case = &fixture("models")["gbr"];
        let data = train_data(case);
        let model = train(&rows(&data), "histstats-face-v2").unwrap();
        assert!(matches!(model.regressor, Regressor::Boosting { .. }));
        let worst = check_predictions(&model, case, 1e-9);
        eprintln!("boosting, worst relative difference {worst:e}");
    }
}

mod shoot {
    use super::*;
    use calotype_edit::series::{smooth, STRENGTH};
    use calotype_edit::shoot::{calibrate, Calibration};

    fn matrix(v: &Value) -> Vec<Vec<f64>> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|r| {
                r.as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_f64().unwrap())
                    .collect()
            })
            .collect()
    }

    fn floats(v: &Value) -> Vec<f64> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_f64().unwrap())
            .collect()
    }

    fn slider_list(v: &Value) -> Option<Vec<Sliders>> {
        v.as_array().map(|a| a.iter().map(sliders).collect())
    }

    #[test]
    fn calibration_and_series_match_python() {
        let mut n = 0;
        for case in cases("shoot") {
            match case["fn"].as_str().unwrap() {
                "calibrate" => {
                    let a = case["args"].as_array().unwrap();
                    let refs = slider_list(&a[0]).unwrap();
                    let (m_ref, f_ref, m_new, f_new) = (
                        slider_list(&a[1]),
                        matrix(&a[2]),
                        slider_list(&a[3]),
                        matrix(&a[4]),
                    );
                    let kw = &case["kwargs"];
                    let pair = |a: &str, b: &str| kw.get(a).map(|x| (floats(x), floats(&kw[b])));
                    let times = pair("reference_times", "times");
                    let light = pair("reference_light", "light");
                    let camera = kw
                        .get("reference_camera")
                        .map(|x| (matrix(x), matrix(&kw["camera"])));
                    let (out, methods) = calibrate(&Calibration {
                        references: &refs,
                        reference_features: &f_ref,
                        features: &f_new,
                        model: m_ref.as_deref().zip(m_new.as_deref()),
                        times: times.as_ref().map(|(a, b)| (a.as_slice(), b.as_slice())),
                        light: light.as_ref().map(|(a, b)| (a.as_slice(), b.as_slice())),
                        camera: camera.as_ref().map(|(a, b)| (a.as_slice(), b.as_slice())),
                    });
                    let methods: serde_json::Map<String, Value> = methods
                        .into_iter()
                        .map(|(k, m)| (k, Value::from(m.as_str())))
                        .collect();
                    assert_eq!(
                        Value::Object(methods),
                        case["methods"],
                        "methods {}",
                        case["label"]
                    );
                    assert_close(
                        &serde_json::to_value(&out).unwrap(),
                        &case["out"],
                        1e-9,
                        "calibrate",
                    );
                }
                "smooth" => {
                    let values: Vec<Sliders> = slider_list(&case["values"]).unwrap();
                    let fixed: Vec<bool> = case["fixed"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|b| b.as_bool().unwrap())
                        .collect();
                    let times = floats(&case["times"]);
                    let out = smooth(
                        &values,
                        &matrix(&case["features"]),
                        Some(&times),
                        &fixed,
                        STRENGTH,
                    );
                    assert_close(
                        &serde_json::to_value(&out).unwrap(),
                        &case["out"],
                        1e-9,
                        "smooth",
                    );
                }
                other => panic!("unknown fn {other}"),
            }
            n += 1;
        }
        assert_eq!(n, 5);
    }
}

mod plan {
    use super::*;
    use calotype_edit::masks::MaskStrengths;
    use calotype_edit::models::{train, TrainingRow};
    use calotype_edit::plan::{plan_edit, EditProfile, EditRequest, Exif, ShootPhoto};
    use calotype_edit::straighten::{crop_settings, tilt_from_segments};

    #[test]
    fn straighten_maths_matches_python() {
        let mut n = 0;
        for case in cases("straighten") {
            match case["fn"].as_str().unwrap() {
                "crop_settings" => {
                    let got = crop_settings(
                        case["angle"].as_f64().unwrap(),
                        case["w"].as_f64().unwrap(),
                        case["h"].as_f64().unwrap(),
                    );
                    assert_close(&Value::Object(got), &case["out"], 0.0, "crop_settings");
                }
                "tilt_from_segments" => {
                    let segs: Vec<[f64; 4]> = case["segments"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|s| {
                            let v: Vec<f64> = s
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|x| x.as_f64().unwrap())
                                .collect();
                            [v[0], v[1], v[2], v[3]]
                        })
                        .collect();
                    let t = tilt_from_segments(
                        &segs,
                        case["w"].as_f64().unwrap(),
                        case["h"].as_f64().unwrap(),
                    );
                    let got = serde_json::json!({"crop_angle": t.crop_angle, "lines": t.lines, "spread": t.spread});
                    assert_close(&got, &case["out"], 0.0, "tilt_from_segments");
                }
                other => panic!("unknown fn {other}"),
            }
            n += 1;
        }
        assert_eq!(n, 7);
    }

    #[test]
    fn plan_edit_matches_python() {
        let fx = fixture("plan");
        let t = &fx["profile"]["train"];
        let vectors: Vec<Vec<f64>> = t["vectors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                r.as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_f64().unwrap())
                    .collect()
            })
            .collect();
        let targets: Vec<Sliders> = t["targets"]
            .as_array()
            .unwrap()
            .iter()
            .map(sliders)
            .collect();
        let rows: Vec<TrainingRow> = (0..vectors.len())
            .map(|i| TrainingRow {
                vector: &vectors[i],
                target: &targets[i],
                as_shot: t["as_shot"][i].as_bool().unwrap(),
                capture_time: t["capture_times"][i].as_f64(),
            })
            .collect();
        let profile = EditProfile {
            format: FormatType::Raw,
            model: Some(train(&rows, "histstats-face-v2").unwrap()),
            base_preset: settings(&fx["profile"]["base_preset"]),
            retouch: serde_json::from_value::<MaskStrengths>(fx["profile"]["retouch"].clone())
                .unwrap(),
        };
        let photos: Vec<ShootPhoto> = fx["photos"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| ShootPhoto {
                photo_id: p["photo_id"].as_str().unwrap().to_owned(),
                settings: settings(&p["settings"]),
                vector: Some(
                    p["vector"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|x| x.as_f64().unwrap())
                        .collect(),
                ),
                exif: serde_json::from_value::<Exif>(p["exif"].clone()).unwrap(),
                analysis: Some(p["analysis"].clone()),
            })
            .collect();
        for case in fx["cases"].as_array().unwrap() {
            let plan = plan_edit(
                &EditRequest::from_payload(&case["request"]),
                &profile,
                &photos,
            )
            .unwrap();
            let got: Vec<Value> = plan
                .results
                .iter()
                .map(|r| {
                    serde_json::json!({
                        "photo_id": r.photo_id,
                        "lr_settings": r.lr_settings,
                        "retouch": r.retouch,
                        "kept_crop": r.kept_crop,
                    })
                })
                .collect();
            assert_close(
                &Value::Array(got),
                &case["results"],
                1e-9,
                case["label"].as_str().unwrap(),
            );
        }
    }
}
