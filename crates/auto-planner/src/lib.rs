//! Deterministic rough-cut planner and bilingual LocalRecipe parser ported from Editroom.

pub mod apply;
pub mod planner;
pub mod recipe;

pub use apply::{
    ApplySummary, DEFAULT_TITLE_DURATION_US, PHRASE_DISSOLVE_US, apply_decision_to_project,
};
pub use planner::{AutoPlanner, EditDecision, PlannedMusic, PlannedShot, build_scorer, percentile};
pub use recipe::{BUILTIN_LOOKS, FramePref, LocalRecipe, MusicPref, Pace, parse_recipe};
