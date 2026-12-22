//! Meals, recipes and favorites saved in the diary app. Read-only.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::intake::{Intake, Nutrients};

/// Most meals, recipes or favorites returned by one call.
pub const MAX_SAVED: usize = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SavedKind {
    Meals,
    Recipes,
    Favorites,
}

/// Unknown fields are omitted.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct SavedMeal {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub items: Vec<Intake>,
}

#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct SavedRecipe {
    pub recipe_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// For one portion.
    pub per_portion: Nutrients,
}

/// Only the requested list is present.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct SavedFoods {
    /// False if anything was cut off or could not be read.
    pub complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meals: Option<Vec<SavedMeal>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipes: Option<Vec<SavedRecipe>>,
    /// Products and recipes with their saved amount or portions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favorites: Option<Vec<Intake>>,
}

impl SavedFoods {
    pub fn meals(complete: bool, meals: Vec<SavedMeal>) -> Self {
        Self {
            meals: Some(meals),
            ..Self::empty(complete)
        }
    }

    pub fn recipes(complete: bool, recipes: Vec<SavedRecipe>) -> Self {
        Self {
            recipes: Some(recipes),
            ..Self::empty(complete)
        }
    }

    pub fn favorites(complete: bool, favorites: Vec<Intake>) -> Self {
        Self {
            favorites: Some(favorites),
            ..Self::empty(complete)
        }
    }

    fn empty(complete: bool) -> Self {
        Self {
            complete,
            meals: None,
            recipes: None,
            favorites: None,
        }
    }
}

/// Matches names that contain every word, ignoring case. Without words, everything matches.
#[derive(Debug, Clone)]
pub struct NameFilter(Vec<String>);

impl NameFilter {
    pub fn new(name: Option<&str>) -> Self {
        let name = name.unwrap_or_default().to_lowercase();
        Self(name.split_whitespace().map(str::to_owned).collect())
    }

    /// An unknown name only matches if there is nothing to look for.
    pub fn matches(&self, name: Option<&str>) -> bool {
        let name = name.unwrap_or_default().to_lowercase();
        self.0.iter().all(|word| name.contains(word))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_filter_needs_every_word_in_any_order_and_case() {
        for (filter, name, matches) in [
            (Some("LUNCH"), Some("Quick lunch"), true),
            (Some("lunch quick"), Some("Quick lunch"), true),
            (Some("müsli"), Some("MÜSLI mit Obst"), true),
            (Some("lunch box"), Some("Quick lunch"), false),
            (Some("lunch"), None, false),
            (Some("  "), None, true),
            (None, Some("Quick lunch"), true),
            (None, None, true),
        ] {
            let found = NameFilter::new(filter).matches(name);
            assert_eq!(found, matches, "{filter:?} {name:?}");
        }
    }
}
