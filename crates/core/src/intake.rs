//! Readable diary rows for display. Unlike an [`Entry`](crate::Entry), a row can lack details, so
//! writes and undo never use it.
use serde::Serialize;
use uuid::Uuid;

use crate::{Meal, Nutrition, Product, Recipe, Unit};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum IntakeKind {
    Product,
    Recipe,
    Quick,
}

/// Each value is optional because sources may record only some of them.
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Nutrients {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kcal: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protein_g: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub carbs_g: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fat_g: Option<f64>,
}

impl Nutrients {
    #[must_use]
    pub fn scaled(self, factor: f64) -> Self {
        let scale = |value: Option<f64>| value.map(|value| value * factor);
        Self {
            kcal: scale(self.kcal),
            protein_g: scale(self.protein_g),
            carbs_g: scale(self.carbs_g),
            fat_g: scale(self.fat_g),
        }
    }
}

impl From<Nutrition> for Nutrients {
    fn from(value: Nutrition) -> Self {
        Self {
            kcal: Some(value.kcal),
            protein_g: Some(value.protein_g),
            carbs_g: Some(value.carbs_g),
            fat_g: Some(value.fat_g),
        }
    }
}

/// Unknown fields are omitted.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Intake {
    pub kind: IntakeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meal: Option<Meal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>,
    /// Products only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_id: Option<Uuid>,
    /// Recipes only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipe_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<Unit>,
    /// Products, in unit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amount: Option<f64>,
    /// Recipes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub portions: Option<f64>,
    /// For the whole intake.
    pub nutrients: Nutrients,
}

impl Intake {
    /// A row of which only the kind is known.
    pub fn new(kind: IntakeKind) -> Self {
        Self {
            kind,
            meal: None,
            name: None,
            brand: None,
            product_id: None,
            recipe_id: None,
            unit: None,
            amount: None,
            portions: None,
            nutrients: Nutrients::default(),
        }
    }

    /// An amount of a product that belongs to no diary meal.
    pub fn of_product(product: &Product, amount: f64) -> Self {
        Self {
            name: Some(product.name.clone()),
            brand: product.brand.clone(),
            product_id: Some(product.id),
            unit: Some(product.unit),
            amount: Some(amount),
            nutrients: Nutrients::from(product.per_100).scaled(amount / 100.0),
            ..Self::new(IntakeKind::Product)
        }
    }

    /// Portions of a recipe that belong to no diary meal.
    pub fn of_recipe(recipe: &Recipe, portions: f64) -> Self {
        Self {
            name: Some(recipe.name.clone()),
            recipe_id: Some(recipe.id),
            portions: Some(portions),
            nutrients: Nutrients::from(recipe.per_portion).scaled(portions),
            ..Self::new(IntakeKind::Recipe)
        }
    }
}

/// One date's rows. They may be incomplete, so never add them up to get daily totals.
#[derive(Debug, Clone, PartialEq)]
pub struct Intakes {
    /// False if any row or detail could not be read.
    pub complete: bool,
    pub entries: Vec<Intake>,
}
