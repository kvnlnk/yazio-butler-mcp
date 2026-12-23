//! Training and activity of one date, for display only. Whether a goal already accounts for them
//! is unknown, so never add their calories to totals, goals or remainders.
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Exercise {
    pub name: String,
    /// Assumed minutes. The source's unit is unverified.
    pub minutes: f64,
    pub kcal: f64,
}

/// Unknown fields are omitted.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Activity {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kcal: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Exercises {
    pub trainings: Vec<Exercise>,
    /// Null if not recorded.
    pub activity: Option<Activity>,
}
