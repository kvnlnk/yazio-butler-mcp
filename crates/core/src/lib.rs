//! Shared food diary types. Amounts are in the product's base unit.
use async_trait::async_trait;
use jiff::civil::{Date, DateTime};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use exercise::Exercises;
use intake::Intakes;
use recent::RecentFoods;
use saved::{SavedFoods, SavedKind};
use track::{Kind, Measurement, Measurements};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Unit {
    G,
    Ml,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Meal {
    Breakfast,
    Lunch,
    Dinner,
    Snack,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Nutrition {
    pub kcal: f64,
    pub protein_g: f64,
    pub carbs_g: f64,
    pub fat_g: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Product {
    pub id: Uuid,
    pub name: String,
    pub brand: Option<String>,
    pub unit: Unit,
    pub per_100: Nutrition,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Recipe {
    pub id: Uuid,
    pub name: String,
    pub per_portion: Nutrition,
}

/// What was eaten, and how much of it.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Product {
        product_id: Uuid,
        amount: f64,
    },
    Recipe {
        recipe_id: Uuid,
        portions: f64,
    },
    /// Writable only if [`quick::is_valid`]. A macro that is not given is unknown, not zero.
    Quick {
        name: String,
        kcal: f64,
        protein_g: Option<f64>,
        carbs_g: Option<f64>,
        fat_g: Option<f64>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: Uuid,
    pub item: Item,
    pub meal: Meal,
    pub date: Date,
}

/// One date's rows, as far as they can be compared with own entries.
#[derive(Debug, Clone, PartialEq)]
pub struct Entries {
    /// Names and values are exactly as listed, so a quick entry of others may be invalid to write.
    pub rows: Vec<Entry>,
    /// IDs of listed rows that could not be read.
    pub other_ids: Vec<Uuid>,
    /// IDs of those recipes and quick entries among the `rows` whose time of day is not the one
    /// [`Diary::add`] sends. An own entry among them was changed. For rows of others the time means
    /// nothing.
    pub retimed_ids: Vec<Uuid>,
    /// False if the diary left out the recipes or quick entries, so that some rows may be hidden.
    pub complete: bool,
}

impl Entries {
    /// Fails if `own` entries of this date could be listed without being among the `rows`. Such an
    /// entry must never count as absent. Unreadable rows of others are fine.
    pub fn verify<'a>(&self, own: impl IntoIterator<Item = &'a Entry>) -> Result<(), DiaryError> {
        let hidden = own.into_iter().any(|entry| {
            let is_product = matches!(entry.item, Item::Product { .. });
            self.other_ids.contains(&entry.id)
                || (!self.complete
                    && !is_product
                    && !self.rows.iter().any(|row| row.id == entry.id))
        });
        if hidden {
            return Err(DiaryError::InvalidResponse);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Day {
    #[schemars(with = "String", extend("format" = "date"))]
    pub date: Date,
    pub consumed: Nutrition,
    pub goal: Option<Nutrition>,
    pub water_ml: Option<u32>,
}

/// One date's totals within a range. The [`period`] review validates the values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DayTotals {
    pub date: Date,
    pub consumed: Nutrition,
    pub kcal_goal: Option<f64>,
}

/// One weight measurement at local time. The [`period`] review validates the values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weighing {
    pub at: DateTime,
    pub kg: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DiaryError {
    #[error("authentication failed")]
    Authentication,
    #[error("diary unavailable")]
    Unavailable,
    #[error("unexpected diary response")]
    InvalidResponse,
    #[error("product not found")]
    NotFound,
    #[error("recipe not found")]
    RecipeNotFound,
    #[error("request rejected")]
    Rejected,
    /// The server refused the request with this HTTP client error status.
    #[error("request rejected (HTTP {0})")]
    RejectedStatus(u16),
}

#[async_trait]
pub trait Diary: Send + Sync {
    async fn day(&self, date: Date) -> Result<Day, DiaryError>;
    /// Totals for `start` to `end`, both inclusive. Dates without a record are absent.
    async fn nutrients_daily(&self, start: Date, end: Date) -> Result<Vec<DayTotals>, DiaryError>;
    /// Every weight measurement from `start` to `end`, both inclusive, in any order.
    async fn weighings(&self, start: Date, end: Date) -> Result<Vec<Weighing>, DiaryError>;
    async fn search(&self, query: &str) -> Result<Vec<Product>, DiaryError>;
    async fn product(&self, id: Uuid) -> Result<Product, DiaryError>;
    async fn recipe(&self, id: Uuid) -> Result<Recipe, DiaryError>;
    /// Rows for writes and undo. Unreadable products fail the whole call, other unreadable rows are
    /// only listed by ID. Use [`Entries::verify`] before concluding that an own entry is absent.
    async fn entries(&self, date: Date) -> Result<Entries, DiaryError>;
    /// Every kind of row with its details, for display only. Unreadable details leave a row
    /// incomplete, while authentication errors fail the whole call.
    async fn intakes(&self, date: Date) -> Result<Intakes, DiaryError>;
    /// Training of every kind, plus the activity if there is any.
    async fn exercises(&self, date: Date) -> Result<Exercises, DiaryError>;
    /// Products of the latest entries, ordered by [`recent::rank`]. Unreadable entries and
    /// products are left out, while authentication errors fail the whole call.
    async fn recent_foods(&self, meal: Option<Meal>) -> Result<RecentFoods, DiaryError>;
    /// Up to [`saved::MAX_SAVED`] saved foods whose name passes the [`saved::NameFilter`].
    /// Unreadable details leave a row incomplete, while authentication errors fail the whole call.
    async fn saved_foods(
        &self,
        kind: SavedKind,
        name: Option<&str>,
    ) -> Result<SavedFoods, DiaryError>;
    async fn add(&self, entries: &[Entry]) -> Result<(), DiaryError>;
    async fn remove(&self, ids: &[Uuid]) -> Result<(), DiaryError>;
    /// The exact daily water total. Missing values are errors.
    async fn water(&self, date: Date) -> Result<u32, DiaryError>;
    /// Replaces the daily total in whole millilitres.
    async fn set_water(&self, at: DateTime, total_ml: u32) -> Result<(), DiaryError>;
    /// One date's weights or trainings for writes and undo. Fails if they cannot be listed. Use
    /// [`Measurements::verify`] before concluding that an own measurement is absent.
    async fn measurements(&self, kind: Kind, date: Date) -> Result<Measurements, DiaryError>;
    async fn record(&self, measurement: &Measurement) -> Result<(), DiaryError>;
    /// Removes one measurement of this kind.
    async fn erase(&self, kind: Kind, id: Uuid) -> Result<(), DiaryError>;
}
pub mod demo;
pub mod exercise;
pub mod intake;
pub mod period;
pub mod preview;
pub mod quick;
pub mod recent;
pub mod saved;
pub mod track;
pub mod water;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_entries_that_may_be_hidden_are_never_absent() {
        let entry = |id, item| Entry {
            id: Uuid::from_u128(id),
            item,
            meal: Meal::Lunch,
            date: Date::MIN,
        };
        let product = entry(
            1,
            Item::Product {
                product_id: Uuid::from_u128(10),
                amount: 1.0,
            },
        );
        let recipe = entry(
            2,
            Item::Recipe {
                recipe_id: Uuid::from_u128(20),
                portions: 1.0,
            },
        );
        let own = [product.clone(), recipe.clone()];
        let listed = |rows: &[&Entry], other_ids: &[u128], complete| Entries {
            rows: rows.iter().copied().cloned().collect(),
            other_ids: other_ids.iter().copied().map(Uuid::from_u128).collect(),
            retimed_ids: Vec::new(),
            complete,
        };
        let hidden = Err(DiaryError::InvalidResponse);
        for (entries, expected) in [
            (listed(&[], &[], true), Ok(())),
            (listed(&[&product, &recipe], &[], true), Ok(())),
            // Rows of others never matter.
            (listed(&[], &[3, 4], true), Ok(())),
            // An own ID can also show up as a row of another kind.
            (listed(&[&recipe], &[1], true), hidden),
            (listed(&[&product], &[3, 2], true), hidden),
            (listed(&[&product, &recipe], &[2], true), hidden),
            // Without the list of recipes, only a visible recipe is certain.
            (listed(&[&product], &[], false), hidden),
            (listed(&[&recipe], &[], false), Ok(())),
        ] {
            assert_eq!(entries.verify(&own), expected, "{entries:?}");
        }
        assert_eq!(listed(&[], &[], false).verify([&product]), Ok(()));
    }
}
