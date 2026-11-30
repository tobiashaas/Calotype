//! How far a Profile has learned its look: a stage from the number of photos it learned from,
//! the photos to the next stage, and how often retraining pays off at this stage.
//!
//! The thresholds are measured, not borrowed (`examples/learning_curve.rs`, Marryween,
//! 2026-11-30, 321 photos held out in blocks — all sliders within tolerance):
//! 10 → 8 %, 25 → 13 %, 50 → 21 %, 100 → 24 %, 200 → 25 %, 400 → 30 %, 800 → 38 %,
//! 1,300 → 39 %. Steep up to ~50, a plateau to ~200, a second rise to ~800, flat after.
//! One look so far: confirm on a second Profile before trusting them further.

use serde::Serialize;

/// (first photo count of the stage, stage, retrain after this many new photos)
const STAGES: [(usize, &str, usize); 4] = [
    (0, "learning", 25),
    (50, "usable", 50),
    (400, "good", 200),
    (800, "mature", 200),
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Maturity {
    /// learning | usable | good | mature
    pub stage: &'static str,
    pub learned: usize,
    /// Photo count where the next stage begins, and its name (none once mature).
    pub next_at: Option<usize>,
    pub next_stage: Option<&'static str>,
    /// Where the stages between the first and the last begin: marks on the bar.
    pub marks: Vec<(usize, &'static str)>,
    /// The count where the last stage begins: the bar's full length.
    pub mature_at: usize,
    /// New photos after which retraining is worth it at this stage.
    pub retrain_every: usize,
}

pub fn of(learned: usize) -> Maturity {
    let i = STAGES
        .iter()
        .rposition(|(from, _, _)| learned >= *from)
        .unwrap_or(0);
    let (_, stage, retrain_every) = STAGES[i];
    Maturity {
        stage,
        learned,
        next_at: STAGES.get(i + 1).map(|(from, _, _)| *from),
        next_stage: STAGES.get(i + 1).map(|(_, name, _)| *name),
        marks: STAGES[1..STAGES.len() - 1]
            .iter()
            .map(|(from, name, _)| (*from, *name))
            .collect(),
        mature_at: STAGES[STAGES.len() - 1].0,
        retrain_every,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_follow_the_learning_curve() {
        assert_eq!(of(0).stage, "learning");
        assert_eq!(of(49).next_at, Some(50));
        assert_eq!(of(50).stage, "usable");
        assert_eq!(of(399).stage, "usable");
        assert_eq!(of(400).stage, "good");
        assert_eq!(
            (of(400).next_at, of(400).next_stage),
            (Some(800), Some("mature"))
        );
        assert_eq!(of(0).marks, vec![(50, "usable"), (400, "good")]);
        let m = of(1331);
        assert_eq!(
            (m.stage, m.next_at, m.mature_at, m.retrain_every),
            ("mature", None, 800, 200)
        );
        assert_eq!(of(10).retrain_every, 25);
    }
}
