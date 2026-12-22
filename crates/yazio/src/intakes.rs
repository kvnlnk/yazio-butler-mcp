//! Reads every consumed item for display. One bad field never hides the rest of a row.
//!
//! The recipe and quick entry fields are known only from the public yazio-mcp client, never
//! verified live.
use std::collections::HashMap;

use butler_core::intake::{Intake, IntakeKind, Intakes, Nutrients};
use butler_core::{DiaryError, Meal, Unit};
use jiff::civil::{Date, DateTime};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::http::Http;
use crate::wire::{DATE_TIME, MAX_KCAL_PER_UNIT, MAX_MACRO_PER_UNIT};
use crate::{CONSUMED_ITEMS, MAX_AMOUNT, date_query};

/// Largest believable nutrient value. It also keeps scaled values finite.
const MAX_NUTRIENT: f64 = 1_000_000.0;

const LISTS: [(&str, IntakeKind); 3] = [
    ("products", IntakeKind::Product),
    ("recipe_portions", IntakeKind::Recipe),
    ("simple_products", IntakeKind::Quick),
];

/// What a product or recipe record says about itself. The default stands for a failed load.
#[derive(Clone, Default)]
struct Details {
    complete: bool,
    name: Option<String>,
    brand: Option<String>,
    unit: Option<Unit>,
    /// Per g or ml for products, per portion for recipes.
    nutrients: Nutrients,
}

/// Loads each record at most once, including failed loads. Can be shared across dates.
pub struct Loader<'a> {
    http: &'a Http,
    details: HashMap<String, Details>,
}

impl<'a> Loader<'a> {
    pub fn new(http: &'a Http) -> Self {
        Self {
            http,
            details: HashMap::new(),
        }
    }

    pub async fn intakes(&mut self, date: Date) -> Result<Intakes, DiaryError> {
        let query = [("date", date_query(date)?)];
        let mut body: Map<String, Value> = self.http.get(CONSUMED_ITEMS, &query).await?;
        let lists = LISTS.map(|(key, kind)| (kind, body.remove(key)));
        if !lists
            .iter()
            .any(|(_, list)| matches!(list, Some(Value::Array(_))))
        {
            return Err(DiaryError::InvalidResponse);
        }
        let mut complete = true;
        let mut entries = Vec::new();
        for (kind, list) in lists {
            let Some(Value::Array(items)) = list else {
                complete = false;
                continue;
            };
            for item in items {
                let mut item = Record::new(item);
                entries.push(self.intake(kind, &mut item, date).await?);
                complete &= item.complete;
            }
        }
        Ok(Intakes { complete, entries })
    }

    async fn intake(
        &mut self,
        kind: IntakeKind,
        item: &mut Record,
        date: Date,
    ) -> Result<Intake, DiaryError> {
        let mut row = Intake {
            meal: item.meal(date),
            ..Intake::new(kind)
        };
        let (details, factor) = match kind {
            IntakeKind::Product => {
                row.product_id = item.id("product_id");
                row.amount = item.number("amount", MAX_AMOUNT);
                let details = self.load("products", row.product_id, product).await?;
                (details, row.amount)
            }
            IntakeKind::Recipe => {
                let id = item.id("recipe_id");
                row.portions = item.number("portion_count", MAX_AMOUNT);
                let details = self.load("recipes", id, recipe).await?;
                (details, row.portions)
            }
            IntakeKind::Quick => {
                row.name = item.name();
                row.nutrients = item.nutrients(Macros::Optional);
                return Ok(row);
            }
        };
        item.complete &= details.complete;
        row.name = details.name;
        row.brand = details.brand;
        row.unit = details.unit;
        if let Some(factor) = factor {
            row.nutrients = details.nutrients.scaled(factor);
        }
        Ok(row)
    }

    async fn load(
        &mut self,
        collection: &str,
        id: Option<Uuid>,
        parse: fn(Record) -> Details,
    ) -> Result<Details, DiaryError> {
        let Some(id) = id else {
            return Ok(Details::default());
        };
        let path = format!("/{collection}/{id}");
        if let Some(known) = self.details.get(&path) {
            return Ok(known.clone());
        }
        let details = match self.http.find(&path).await {
            Ok(body) => parse(Record::new(body)),
            Err(DiaryError::Authentication) => return Err(DiaryError::Authentication),
            Err(_) => Details::default(),
        };
        self.details.insert(path, details.clone());
        Ok(details)
    }
}

fn product(mut record: Record) -> Details {
    let name = record.name();
    let brand = record.text("producer");
    let unit = record.required("base_unit");
    let mut nutrients = record.nutrients(Macros::Required);
    let per_unit = nutrients.kcal.is_none_or(|kcal| kcal <= MAX_KCAL_PER_UNIT)
        && [nutrients.protein_g, nutrients.carbs_g, nutrients.fat_g]
            .into_iter()
            .flatten()
            .all(|grams| grams <= MAX_MACRO_PER_UNIT);
    if !per_unit {
        // Probably all per 100 g, even those small enough to pass.
        nutrients = Nutrients::default();
        record.complete = false;
    }
    Details {
        complete: record.complete,
        name,
        brand,
        unit,
        nutrients,
    }
}

fn recipe(mut record: Record) -> Details {
    let name = record.name();
    let nutrients = record.nutrients(Macros::Required);
    Details {
        complete: record.complete,
        name,
        nutrients,
        ..Details::default()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Macros {
    Required,
    /// Quick entries may record nothing but calories.
    Optional,
}

/// Reads a JSON object field by field and remembers whether anything was unusable.
struct Record {
    value: Value,
    complete: bool,
}

impl Record {
    fn new(value: Value) -> Self {
        Self {
            value,
            complete: true,
        }
    }

    /// Absent and null are fine, a value of the wrong type is not.
    fn optional<T: DeserializeOwned>(&mut self, key: &str) -> Option<T> {
        let value = self.value.get(key).filter(|value| !value.is_null())?;
        let parsed = T::deserialize(value).ok();
        self.complete &= parsed.is_some();
        parsed
    }

    fn required<T: DeserializeOwned>(&mut self, key: &str) -> Option<T> {
        let value = self.optional(key);
        self.require(value)
    }

    fn require<T>(&mut self, value: Option<T>) -> Option<T> {
        self.complete &= value.is_some();
        value
    }

    fn text(&mut self, key: &str) -> Option<String> {
        self.optional::<String>(key)
            .as_deref()
            .and_then(crate::wire::non_blank)
    }

    fn name(&mut self) -> Option<String> {
        let name = self.text("name");
        self.require(name)
    }

    fn id(&mut self, key: &str) -> Option<Uuid> {
        let id = self.optional(key).filter(|id: &Uuid| !id.is_nil());
        self.require(id)
    }

    fn number(&mut self, key: &str, max: f64) -> Option<f64> {
        let value = self
            .optional(key)
            .filter(|value| (0.0..=max).contains(value));
        self.require(value)
    }

    /// A meal belongs to a date, so without the expected date it is unknown.
    fn meal(&mut self, date: Date) -> Option<Meal> {
        let on_date = self
            .optional::<String>("date")
            .and_then(|at| DateTime::strptime(DATE_TIME, &at).ok())
            .filter(|at| at.date() == date);
        let meal = self.required("daytime");
        self.require(on_date).and(meal)
    }

    fn nutrients(&mut self, macros: Macros) -> Nutrients {
        let value = self.value.get("nutrients").cloned().unwrap_or_default();
        let mut values = Record::new(value);
        let kcal = values.number("energy.energy", MAX_NUTRIENT);
        let mut grams = |key| {
            let absent = values.value.get(key).is_none_or(Value::is_null);
            if absent && macros == Macros::Optional {
                return None;
            }
            values.number(key, MAX_NUTRIENT)
        };
        let nutrients = Nutrients {
            kcal,
            protein_g: grams("nutrient.protein"),
            carbs_g: grams("nutrient.carb"),
            fat_g: grams("nutrient.fat"),
        };
        self.complete &= values.complete;
        nutrients
    }
}
