//! YAZIO's JSON shapes and their validated conversion to diary types.
use butler_core::{
    Day, DayTotals, DiaryError, Entries, Entry, Item, Meal, Nutrition, Unit, Weighing, exercise,
    track::{self, Measurement, Measurements},
};
use jiff::civil::{Date, DateTime};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::MAX_AMOUNT;

pub const DATE_TIME: &str = "%Y-%m-%d %H:%M:%S";

/// Upper bounds per 1 g/ml. Pure fat has 9 kcal and 1 g of fat per gram; the slack covers dense
/// liquids and sloppy user-made products, while values that are really per 100 g still stand out.
pub const MAX_KCAL_PER_UNIT: f64 = 20.0;
pub const MAX_MACRO_PER_UNIT: f64 = 2.0;

/// One day. A longer training suggests that the duration is not in minutes.
const MAX_TRAINING_MINUTES: f64 = 24.0 * 60.0;

#[derive(Deserialize)]
struct Nutrients {
    #[serde(rename = "energy.energy")]
    kcal: f64,
    #[serde(rename = "nutrient.protein")]
    protein: f64,
    #[serde(rename = "nutrient.carb")]
    carbs: f64,
    #[serde(rename = "nutrient.fat")]
    fat: f64,
}

impl Nutrients {
    fn totals(&self) -> Result<Nutrition, DiaryError> {
        let values = [self.kcal, self.protein, self.carbs, self.fat];
        check(
            values
                .iter()
                .all(|value| value.is_finite() && *value >= 0.0),
        )?;
        Ok(Nutrition {
            kcal: self.kcal,
            protein_g: self.protein,
            carbs_g: self.carbs,
            fat_g: self.fat,
        })
    }

    /// Product nutrients are stored per single gram or millilitre.
    fn per_100(&self) -> Result<Nutrition, DiaryError> {
        let per_unit = self.totals()?;
        check(
            per_unit.kcal <= MAX_KCAL_PER_UNIT
                && [per_unit.protein_g, per_unit.carbs_g, per_unit.fat_g]
                    .iter()
                    .all(|grams| *grams <= MAX_MACRO_PER_UNIT),
        )?;
        Ok(Nutrition {
            kcal: per_unit.kcal * 100.0,
            protein_g: per_unit.protein_g * 100.0,
            carbs_g: per_unit.carbs_g * 100.0,
            fat_g: per_unit.fat_g * 100.0,
        })
    }
}

#[derive(Deserialize)]
pub struct DailySummary {
    water_intake: Option<f64>,
    goals: Option<Nutrients>,
    meals: Meals,
}

#[derive(Deserialize)]
struct Meals {
    breakfast: MealSummary,
    lunch: MealSummary,
    dinner: MealSummary,
    snack: MealSummary,
}

#[derive(Deserialize)]
struct MealSummary {
    nutrients: Nutrients,
}

impl DailySummary {
    pub fn into_day(self, date: Date) -> Result<Day, DiaryError> {
        let Meals {
            breakfast,
            lunch,
            dinner,
            snack,
        } = self.meals;
        let mut consumed = Nutrition::default();
        for meal in [breakfast, lunch, dinner, snack] {
            let meal = meal.nutrients.totals()?;
            consumed.kcal += meal.kcal;
            consumed.protein_g += meal.protein_g;
            consumed.carbs_g += meal.carbs_g;
            consumed.fat_g += meal.fat_g;
        }
        Ok(Day {
            date,
            consumed,
            goal: self.goals.map(|goals| goals.totals()).transpose()?,
            water_ml: self.water_intake.map(whole_number).transpose()?,
        })
    }
}

/// A missing total cannot safely be treated as zero. Never round a value we may overwrite.
#[derive(Deserialize)]
pub struct Water(Map<String, Value>);

impl Water {
    pub fn total(self) -> Result<u32, DiaryError> {
        let ml = self
            .0
            .get("water_intake")
            .and_then(Value::as_f64)
            .ok_or(DiaryError::InvalidResponse)?;
        check(ml.fract() == 0.0)?;
        whole_number(ml)
    }
}

#[derive(Serialize)]
pub struct NewWater {
    pub date: String,
    pub water_intake: u32,
}

/// One date's totals in a range. Unlike elsewhere, the nutrient names have no prefix.
#[derive(Deserialize)]
pub struct DailyNutrients {
    date: String,
    energy: f64,
    carb: f64,
    protein: f64,
    fat: f64,
    energy_goal: Option<f64>,
}

impl DailyNutrients {
    /// Checks the date format only. The period review validates dates and values together.
    pub fn into_totals(self) -> Result<DayTotals, DiaryError> {
        let date: Date = self.date.parse().map_err(|_| DiaryError::InvalidResponse)?;
        // The parser also accepts a time, which could belong to another local date.
        check(date.to_string() == self.date)?;
        Ok(DayTotals {
            date,
            consumed: Nutrition {
                kcal: self.energy,
                protein_g: self.protein,
                carbs_g: self.carb,
                fat_g: self.fat,
            },
            kcal_goal: self.energy_goal,
        })
    }
}

/// One measurement, with a time of day in `date` and kilograms in `value`.
#[derive(Deserialize)]
pub struct Weight {
    date: String,
    value: f64,
}

impl Weight {
    /// Checks the date format only. The period review validates dates and values together.
    pub fn into_weighing(self) -> Result<Weighing, DiaryError> {
        let at =
            DateTime::strptime(DATE_TIME, &self.date).map_err(|_| DiaryError::InvalidResponse)?;
        Ok(Weighing { at, kg: self.value })
    }
}

/// Both lists are required, because a missing one could hide trainings.
#[derive(Deserialize)]
pub struct Exercises {
    training: Vec<Training>,
    custom_training: Vec<Training>,
    activity: Option<Activity>,
}

#[derive(Deserialize)]
struct Training {
    name: String,
    /// Minutes when written by the public yazio-mcp client. The unit in responses is unverified.
    duration: f64,
    energy: f64,
}

#[derive(Deserialize)]
struct Activity {
    steps: Option<f64>,
    energy: Option<f64>,
}

impl Exercises {
    pub fn into_exercises(self) -> Result<exercise::Exercises, DiaryError> {
        let trainings = self
            .training
            .into_iter()
            .chain(self.custom_training)
            .map(Training::into_exercise)
            .collect::<Result<_, _>>()?;
        let activity = match self.activity {
            Some(Activity { steps, energy }) if steps.is_some() || energy.is_some() => {
                check(energy.is_none_or(is_energy))?;
                Some(exercise::Activity {
                    steps: steps.map(whole_number).transpose()?,
                    kcal: energy,
                })
            }
            _ => None,
        };
        Ok(exercise::Exercises {
            trainings,
            activity,
        })
    }
}

impl Training {
    fn into_exercise(self) -> Result<exercise::Exercise, DiaryError> {
        check((0.0..=MAX_TRAINING_MINUTES).contains(&self.duration) && is_energy(self.energy))?;
        Ok(exercise::Exercise {
            name: non_blank(&self.name).ok_or(DiaryError::InvalidResponse)?,
            minutes: self.duration,
            kcal: self.energy,
        })
    }
}

/// One array per type of body value. A type without measurements can be missing.
#[derive(Deserialize)]
#[serde(transparent)]
pub struct BodyValues(std::collections::BTreeMap<String, Vec<Value>>);

impl BodyValues {
    pub fn into_weights(mut self, date: Date) -> Measurements {
        let weights = self.0.remove("weight").unwrap_or_default();
        let mut listed = Measurements::default();
        list(&mut listed, &weights, date, |row| {
            let kg = row["value"].as_f64()?;
            Some(track::Value::Weight { kg })
        });
        let others = self.0.values().flatten();
        listed.other_ids.extend(others.filter_map(row_id));
        listed
    }
}

/// Both lists are required, because a missing one could hide trainings. Unlike in [`Exercises`],
/// the rows are read one by one.
#[derive(Deserialize)]
#[serde(transparent)]
pub struct Trainings(Map<String, Value>);

impl Trainings {
    pub fn into_measurements(self, date: Date) -> Result<Measurements, DiaryError> {
        let mut listed = Measurements::default();
        for kind in ["training", "custom_training"] {
            let rows = self
                .0
                .get(kind)
                .and_then(Value::as_array)
                .ok_or(DiaryError::InvalidResponse)?;
            list(&mut listed, rows, date, |row| {
                Some(track::Value::Training {
                    // Kept as it is, so that any change to an own training stays visible.
                    name: row["name"].as_str()?.to_owned(),
                    minutes: row["duration"].as_f64()?,
                    kcal: row["energy"].as_f64()?,
                })
            });
            // Butler only writes custom trainings. A readable regular one is never its own.
            if kind == "training" {
                listed.other_ids.extend(rows.iter().filter_map(row_id));
            }
        }
        Ok(listed)
    }
}

fn row_id(row: &Value) -> Option<Uuid> {
    Uuid::deserialize(&row["id"]).ok()
}

/// Adds every row to `listed`, as readable or not.
fn list(
    listed: &mut Measurements,
    rows: &[Value],
    date: Date,
    parse: fn(&Value) -> Option<track::Value>,
) {
    let read = |row: &Value| {
        let text = row["date"].as_str()?;
        let at = DateTime::strptime(DATE_TIME, text).ok()?;
        (at.date() == date && at.strftime(DATE_TIME).to_string() == text).then_some(Measurement {
            id: row_id(row)?,
            at,
            value: parse(row)?,
        })
    };
    for row in rows {
        match read(row) {
            Some(measurement) => listed.rows.push(measurement),
            None => {
                listed.unreadable.push(row_id(row));
            }
        }
    }
}

/// Body for adding one measurement, as a list under the name of its type.
#[derive(Serialize)]
pub enum NewMeasurement<'a> {
    #[serde(rename = "weight")]
    Weight([NewWeight; 1]),
    #[serde(rename = "custom_training")]
    Training([NewTraining<'a>; 1]),
}

#[derive(Serialize)]
pub struct NewWeight {
    id: Uuid,
    date: String,
    value: f64,
}

/// The duration is in minutes. Without energy, YAZIO would store zero.
#[derive(Serialize)]
pub struct NewTraining<'a> {
    id: Uuid,
    date: String,
    name: &'a str,
    duration: f64,
    energy: f64,
}

impl<'a> NewMeasurement<'a> {
    /// Expects a measurement that was checked before.
    pub fn new(measurement: &'a Measurement) -> Self {
        let id = measurement.id;
        let date = measurement.at.strftime(DATE_TIME).to_string();
        match &measurement.value {
            track::Value::Weight { kg } => Self::Weight([NewWeight {
                id,
                date,
                value: *kg,
            }]),
            track::Value::Training {
                name,
                minutes,
                kcal,
            } => Self::Training([NewTraining {
                id,
                date,
                name,
                duration: *minutes,
                energy: *kcal,
            }]),
        }
    }
}

fn is_energy(kcal: f64) -> bool {
    kcal.is_finite() && kcal >= 0.0
}

fn whole_number(value: f64) -> Result<u32, DiaryError> {
    check((0.0..=f64::from(u32::MAX)).contains(&value))?;
    Ok(value.round() as u32)
}

#[derive(Deserialize)]
pub struct Product {
    name: String,
    producer: Option<String>,
    base_unit: Unit,
    nutrients: Nutrients,
}

impl Product {
    pub fn into_product(self, id: Uuid) -> Result<butler_core::Product, DiaryError> {
        let name = non_blank(&self.name).ok_or(DiaryError::InvalidResponse)?;
        check(!id.is_nil())?;
        Ok(butler_core::Product {
            id,
            name,
            brand: self.producer.as_deref().and_then(non_blank),
            unit: self.base_unit,
            per_100: self.nutrients.per_100()?,
        })
    }
}

/// Unlike a product's, its nutrients belong to one portion.
#[derive(Deserialize)]
pub struct Recipe {
    name: String,
    nutrients: Nutrients,
}

impl Recipe {
    pub fn into_recipe(self, id: Uuid) -> Result<butler_core::Recipe, DiaryError> {
        Ok(butler_core::Recipe {
            id,
            name: non_blank(&self.name).ok_or(DiaryError::InvalidResponse)?,
            per_portion: self.nutrients.totals()?,
        })
    }
}

#[derive(Deserialize)]
struct SearchHit {
    product_id: Uuid,
    #[serde(flatten)]
    product: Product,
}

/// Converts up to `limit` hits. The food database is crowd-sourced, so single bad records are
/// skipped; if no record is usable, the format itself is probably not what we expect.
pub fn search_results(
    hits: Vec<Value>,
    limit: usize,
) -> Result<Vec<butler_core::Product>, DiaryError> {
    let had_hits = !hits.is_empty();
    let products: Vec<_> = hits
        .into_iter()
        .filter_map(|hit| {
            let hit: SearchHit = serde_json::from_value(hit).ok()?;
            hit.product.into_product(hit.product_id).ok()
        })
        .take(limit)
        .collect();
    check(!had_hits || !products.is_empty())?;
    Ok(products)
}

/// Products must all be readable. Of the other lists, only own rows matter, and those are unknown
/// here, so they are read row by row.
#[derive(Deserialize)]
pub struct ConsumedItems {
    products: Vec<ConsumedProduct>,
    #[serde(default)]
    recipe_portions: Value,
    #[serde(default)]
    simple_products: Value,
}

#[derive(Deserialize)]
struct ConsumedProduct {
    id: Uuid,
    product_id: Uuid,
    date: String,
    daytime: Meal,
    amount: f64,
}

#[derive(Deserialize)]
struct ConsumedRecipe {
    id: Uuid,
    recipe_id: Uuid,
    date: String,
    daytime: Meal,
    portion_count: f64,
}

#[derive(Deserialize)]
struct ConsumedQuick {
    id: Uuid,
    date: String,
    daytime: Meal,
    name: String,
    /// A map, because a derived struct would also accept an array with values by position.
    nutrients: Map<String, Value>,
}

impl ConsumedItems {
    pub fn into_entries(self, date: Date) -> Result<Entries, DiaryError> {
        let mut rows = self
            .products
            .into_iter()
            .map(|item| item.into_entry(date))
            .collect::<Result<Vec<_>, _>>()?;
        let mut other_ids = Vec::new();
        let mut retimed_ids = Vec::new();
        let mut complete = true;
        let mut read = |list: Value, parse: fn(&Value, Date) -> Option<Entry>| {
            let Value::Array(items) = list else {
                complete = false;
                return;
            };
            for item in items {
                match parse(&item, date) {
                    Some(entry) => {
                        if item["date"] != written_at(date) {
                            retimed_ids.push(entry.id);
                        }
                        rows.push(entry);
                    }
                    // Without a UUID the row cannot be one of ours.
                    None => other_ids.extend(Uuid::deserialize(&item["id"]).ok()),
                }
            }
        };
        read(self.recipe_portions, |item, date| {
            let recipe = ConsumedRecipe::deserialize(item).ok()?;
            recipe.into_entry(date).ok()
        });
        read(self.simple_products, |item, date| {
            let quick = ConsumedQuick::deserialize(item).ok()?;
            quick.into_entry(date).ok()
        });
        Ok(Entries {
            rows,
            other_ids,
            retimed_ids,
            complete,
        })
    }
}

impl ConsumedProduct {
    fn into_entry(self, date: Date) -> Result<Entry, DiaryError> {
        check(is_on(&self.date, date) && (0.0..=MAX_AMOUNT).contains(&self.amount))?;
        Ok(Entry {
            id: self.id,
            item: Item::Product {
                product_id: self.product_id,
                amount: self.amount,
            },
            meal: self.daytime,
            date,
        })
    }
}

impl ConsumedRecipe {
    fn into_entry(self, date: Date) -> Result<Entry, DiaryError> {
        check(is_on(&self.date, date) && (0.0..=MAX_AMOUNT).contains(&self.portion_count))?;
        Ok(Entry {
            id: self.id,
            item: Item::Recipe {
                recipe_id: self.recipe_id,
                portions: self.portion_count,
            },
            meal: self.daytime,
            date,
        })
    }
}

impl ConsumedQuick {
    /// Keeps the name as it is, so that any change to an own entry stays visible. Only calories are
    /// required. An unusable macro counts as absent, so it never hides the row, but an own entry
    /// that was sent with this macro counts as changed.
    fn into_entry(self, date: Date) -> Result<Entry, DiaryError> {
        check(is_on(&self.date, date))?;
        let value = |key: &str| self.nutrients.get(key).and_then(Value::as_f64);
        Ok(Entry {
            id: self.id,
            item: Item::Quick {
                kcal: value("energy.energy").ok_or(DiaryError::InvalidResponse)?,
                protein_g: value("nutrient.protein"),
                carbs_g: value("nutrient.carb"),
                fat_g: value("nutrient.fat"),
                name: self.name,
            },
            meal: self.daytime,
            date,
        })
    }
}

/// Local wall-clock time of every new entry. [`Entry`] has no time of day, so it is midnight.
fn written_at(date: Date) -> String {
    format!("{date} 00:00:00")
}

fn is_on(date_time: &str, date: Date) -> bool {
    DateTime::strptime(DATE_TIME, date_time).is_ok_and(|at| at.date() == date)
}

/// Body for adding entries. YAZIO expects all three lists, even when empty.
#[derive(Serialize)]
pub struct NewItems {
    products: Vec<NewProduct>,
    recipe_portions: Vec<NewRecipePortion>,
    simple_products: Vec<NewQuick>,
}

#[derive(Serialize)]
struct NewQuick {
    id: Uuid,
    date: String,
    daytime: Meal,
    name: String,
    nutrients: NewNutrients,
}

/// A macro that was not given is left out. Zero would be a claim.
#[derive(Serialize)]
struct NewNutrients {
    #[serde(rename = "energy.energy")]
    kcal: f64,
    #[serde(rename = "nutrient.protein", skip_serializing_if = "Option::is_none")]
    protein: Option<f64>,
    #[serde(rename = "nutrient.carb", skip_serializing_if = "Option::is_none")]
    carbs: Option<f64>,
    #[serde(rename = "nutrient.fat", skip_serializing_if = "Option::is_none")]
    fat: Option<f64>,
}

#[derive(Serialize)]
struct NewRecipePortion {
    id: Uuid,
    recipe_id: Uuid,
    date: String,
    daytime: Meal,
    portion_count: f64,
}

#[derive(Serialize)]
struct NewProduct {
    id: Uuid,
    product_id: Uuid,
    date: String,
    daytime: Meal,
    amount: f64,
    /// Always null: amounts are given in the base unit, not in named servings.
    serving: Option<String>,
    serving_quantity: Option<f64>,
}

impl NewItems {
    /// Expects entries that were checked before.
    pub fn new(entries: &[Entry]) -> Self {
        let mut new = Self {
            products: Vec::new(),
            recipe_portions: Vec::new(),
            simple_products: Vec::new(),
        };
        for entry in entries {
            let date = written_at(entry.date);
            match entry.item {
                Item::Product { product_id, amount } => new.products.push(NewProduct {
                    id: entry.id,
                    product_id,
                    date,
                    daytime: entry.meal,
                    amount,
                    serving: None,
                    serving_quantity: None,
                }),
                Item::Recipe {
                    recipe_id,
                    portions,
                } => new.recipe_portions.push(NewRecipePortion {
                    id: entry.id,
                    recipe_id,
                    date,
                    daytime: entry.meal,
                    portion_count: portions,
                }),
                Item::Quick {
                    ref name,
                    kcal,
                    protein_g,
                    carbs_g,
                    fat_g,
                } => new.simple_products.push(NewQuick {
                    id: entry.id,
                    date,
                    daytime: entry.meal,
                    name: name.clone(),
                    nutrients: NewNutrients {
                        kcal,
                        protein: protein_g,
                        carbs: carbs_g,
                        fat: fat_g,
                    },
                }),
            }
        }
        new
    }
}

fn check(valid: bool) -> Result<(), DiaryError> {
    valid.then_some(()).ok_or(DiaryError::InvalidResponse)
}

pub fn non_blank(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}
