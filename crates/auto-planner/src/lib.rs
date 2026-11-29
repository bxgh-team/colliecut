//! Deterministic rough-cut planner and bilingual LocalRecipe parser ported from Editroom.

pub mod apply;
pub mod local_brain;
pub mod planner;
pub mod recipe;

pub use apply::{
    ApplySummary, DEFAULT_TITLE_DURATION_US, PHRASE_DISSOLVE_US, apply_decision_to_project,
};
pub use local_brain::{
    LocalBrainContext, LocalBrainResult, LocalCommand, execute_local_brain, parse_local_commands,
    should_escalate_to_planner_or_llm,
};
pub use planner::{AutoPlanner, EditDecision, PlannedMusic, PlannedShot, build_scorer, percentile};
pub use recipe::{BUILTIN_LOOKS, FramePref, LocalRecipe, MusicPref, Pace, parse_recipe};
