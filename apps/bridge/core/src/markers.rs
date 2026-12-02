//! The photographer's Marker for Accepted photos (GLOSSARY: Marker, Accepted photo): a colour
//! label, or a minimum of stars. The one place this rule lives (ADR 013 update 2026-11-30) —
//! the plugin sends ratings and labels, the window shows what the Bridge decides.

use serde_json::{json, Value};

/// Lightroom's colour of a label as a sidecar or a catalog file holds it — the label's TEXT,
/// which follows Lightroom's language ("Grün"). A Marker names the colour ("green", what the
/// plugin sends), so the text is mapped for Lightroom's own English and German label sets; a
/// custom label text stays as it is and matches only a Marker of that same text.
pub fn colour_name(label_text: &str) -> String {
    let text = label_text.trim().to_lowercase();
    let colour = match text.as_str() {
        "red" | "rot" => "red",
        "yellow" | "gelb" => "yellow",
        "green" | "grün" => "green",
        "blue" | "blau" => "blue",
        "purple" | "lila" | "violett" => "purple",
        _ => return text,
    };
    colour.to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Marker {
    /// A photo with this colour label (Lightroom's label name, e.g. "green").
    Label(String),
    /// A photo with at least this many stars (1–5).
    Rating(u8),
}

impl Marker {
    /// A marker as the plugin and the profile store it. `Ok(None)`: no marker (`null`,
    /// `{"kind": "none"}`). `Err`: a marker that cannot work (a rating without `min`, an empty
    /// label, an unknown kind) — refused, never guessed.
    pub fn parse(value: Option<&Value>) -> Result<Option<Marker>, String> {
        let Some(v) = value.filter(|v| !v.is_null()) else {
            return Ok(None);
        };
        match v["kind"].as_str() {
            Some("none") => Ok(None),
            Some("label") => match v["value"].as_str().map(str::trim) {
                Some(label) if !label.is_empty() && label != "none" => {
                    Ok(Some(Marker::Label(label.to_owned())))
                }
                _ => Err("a label marker needs a colour (value)".into()),
            },
            Some("rating") => match v["min"].as_u64() {
                Some(min @ 1..=5) => Ok(Some(Marker::Rating(min as u8))),
                _ => Err("a rating marker needs min stars between 1 and 5".into()),
            },
            _ => Err("marker kind must be none, label or rating".into()),
        }
    }

    /// A stored marker read leniently: one that cannot work counts as no marker.
    pub fn lenient(value: Option<&Value>) -> Option<Marker> {
        Marker::parse(value).ok().flatten()
    }

    /// Does a photo with this colour label and rating carry the marker?
    pub fn accepts(&self, label: Option<&str>, rating: Option<i64>) -> bool {
        match self {
            Marker::Label(want) => label.is_some_and(|l| l == want),
            Marker::Rating(min) => rating.is_some_and(|r| r >= i64::from(*min)),
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Marker::Label(v) => json!({ "kind": "label", "value": v }),
            Marker::Rating(min) => json!({ "kind": "rating", "min": min }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_s_text_is_its_colour_for_the_marker() {
        let green = Marker::Label("green".into());
        assert!(green.accepts(Some(&colour_name("Grün")), None));
        assert!(green.accepts(Some(&colour_name("Green")), None));
        assert!(!green.accepts(Some(&colour_name("Rot")), None));
        assert_eq!(
            colour_name("Zur Abgabe"),
            "zur abgabe",
            "a custom label stays"
        );
    }

    #[test]
    fn markers_parse_and_accept() {
        let green = Marker::parse(Some(&json!({"kind": "label", "value": "green"}))).unwrap();
        assert_eq!(green, Some(Marker::Label("green".into())));
        let green = green.unwrap();
        assert!(green.accepts(Some("green"), None));
        assert!(!green.accepts(Some("red"), Some(5)));
        assert!(!green.accepts(None, None));

        let four = Marker::parse(Some(&json!({"kind": "rating", "min": 4})))
            .unwrap()
            .unwrap();
        assert!(four.accepts(None, Some(4)) && four.accepts(None, Some(5)));
        assert!(!four.accepts(Some("green"), Some(3)) && !four.accepts(None, None));
        assert_eq!(four.to_value(), json!({"kind": "rating", "min": 4}));

        assert_eq!(Marker::parse(None).unwrap(), None);
        assert_eq!(Marker::parse(Some(&Value::Null)).unwrap(), None);
        assert_eq!(Marker::parse(Some(&json!({"kind": "none"}))).unwrap(), None);
    }

    #[test]
    fn markers_that_cannot_work_are_refused() {
        for bad in [
            json!({"kind": "rating"}),
            json!({"kind": "rating", "min": 0}),
            json!({"kind": "rating", "min": 9}),
            json!({"kind": "label"}),
            json!({"kind": "label", "value": " "}),
            json!({"kind": "stars", "min": 4}),
        ] {
            assert!(Marker::parse(Some(&bad)).is_err(), "{bad}");
            assert_eq!(Marker::lenient(Some(&bad)), None, "stored: counts as none");
        }
    }
}
