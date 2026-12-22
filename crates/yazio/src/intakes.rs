//! Reads consumed items for display. In a day's list, one bad field never hides the rest of a row.
//!
//! The recipe and quick entry fields and the list of latest items are known only from the public
//! yazio-mcp client, never verified live.
use std::collections::HashMap;
use std::fmt;

use butler_core::intake::{Intake, IntakeKind, Intakes, Nutrients};
use butler_core::recent::{Logged, MAX_ENTRIES, RecentFood, RecentFoods, Usage};
use butler_core::{DiaryError, Meal, Nutrition, Product, Unit};
use jiff::civil::{Date, DateTime};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::http::Http;
use crate::wire::{DATE_TIME, MAX_KCAL_PER_UNIT, MAX_MACRO_PER_UNIT};
use crate::{CONSUMED_ITEMS, MAX_AMOUNT, date_query};

/// Largest believable nutrient value. It also keeps scaled values finite.
const MAX_NUTRIENT: f64 = 1_000_000.0;

pub const LISTS: [(&str, IntakeKind); 3] = [
    ("products", IntakeKind::Product),
    ("recipe_portions", IntakeKind::Recipe),
    ("simple_products", IntakeKind::Quick),
];

/// What a product or recipe record says about itself. The default stands for a failed load.
#[derive(Clone, Default)]
pub struct Details {
    pub complete: bool,
    pub name: Option<String>,
    brand: Option<String>,
    unit: Option<Unit>,
    /// Per g or ml for products, per portion for recipes.
    pub nutrients: Nutrients,
}

impl Details {
    /// Only complete details make a product that can be logged again.
    fn into_product(self, id: Uuid) -> Option<Product> {
        if !self.complete {
            return None;
        }
        let per_100 = self.nutrients.scaled(100.0);
        Some(Product {
            id,
            name: self.name?,
            brand: self.brand,
            unit: self.unit?,
            per_100: Nutrition {
                kcal: per_100.kcal?,
                protein_g: per_100.protein_g?,
                carbs_g: per_100.carbs_g?,
                fat_g: per_100.fat_g?,
            },
        })
    }
}

/// Details by path, including failed loads.
#[derive(Default)]
pub struct Cache(HashMap<String, Details>);

impl Cache {
    /// Lets the next loader try failed or incomplete records again.
    pub fn forget_failures(&mut self) {
        self.0.retain(|_, details| details.complete);
    }
}

/// Hides what the user has eaten.
impl fmt::Debug for Cache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cache").finish_non_exhaustive()
    }
}

/// Loads each record at most once per cache, including failed loads.
pub struct Loader<'a> {
    http: &'a Http,
    cache: &'a mut Cache,
    /// How many more detail requests may be sent, if limited. Beyond that, unknown records count as
    /// failed.
    budget: Option<usize>,
}

impl<'a> Loader<'a> {
    pub fn new(http: &'a Http, cache: &'a mut Cache) -> Self {
        Self {
            http,
            cache,
            budget: None,
        }
    }

    /// Sends at most `budget` detail requests. To keep that exact, a request refused with a 401
    /// fails at once instead of being repeated with a renewed token.
    pub fn with_budget(http: &'a Http, cache: &'a mut Cache, budget: usize) -> Self {
        Self {
            budget: Some(budget),
            ..Self::new(http, cache)
        }
    }

    /// Adds product details to ranked usages. `complete` tells whether all entries were readable.
    pub async fn recent_foods(
        &mut self,
        usages: Vec<Usage>,
        mut complete: bool,
    ) -> Result<RecentFoods, DiaryError> {
        let mut products = Vec::with_capacity(usages.len());
        for usage in usages {
            let id = usage.product_id;
            let details = self.load("products", Some(id), product).await?;
            match details.into_product(id) {
                Some(product) => products.push(RecentFood::new(product, usage)),
                None => complete = false,
            }
        }
        Ok(RecentFoods { complete, products })
    }

    pub async fn intakes(&mut self, date: Date) -> Result<Intakes, DiaryError> {
        let query = [("date", date_query(date)?)];
        let body: Map<String, Value> = self.http.get(CONSUMED_ITEMS, &query).await?;
        if !LISTS
            .iter()
            .any(|(key, _)| body.get(*key).is_some_and(Value::is_array))
        {
            return Err(DiaryError::InvalidResponse);
        }
        self.rows(body, Some(date)).await
    }

    /// Describes the items of all three [`LISTS`]. Only items consumed on a date have a meal.
    pub async fn rows(
        &mut self,
        mut lists: Map<String, Value>,
        date: Option<Date>,
    ) -> Result<Intakes, DiaryError> {
        let mut complete = true;
        let mut entries = Vec::new();
        for (key, kind) in LISTS {
            let Some(Value::Array(items)) = lists.remove(key) else {
                complete = false;
                continue;
            };
            for item in items {
                let mut item = Record::new(item);
                let meal = date.and_then(|date| item.meal(date));
                let row = self.item(kind, &mut item).await?;
                entries.push(Intake { meal, ..row });
                complete &= item.complete;
            }
        }
        Ok(Intakes { complete, entries })
    }

    /// Everything about an item except its meal.
    pub async fn item(
        &mut self,
        kind: IntakeKind,
        item: &mut Record,
    ) -> Result<Intake, DiaryError> {
        let mut row = Intake::new(kind);
        let (details, factor) = match kind {
            IntakeKind::Product => {
                row.product_id = item.id("product_id");
                row.amount = item.number("amount", MAX_AMOUNT);
                let details = self.load("products", row.product_id, product).await?;
                (details, row.amount)
            }
            IntakeKind::Recipe => {
                row.recipe_id = item.id("recipe_id");
                row.portions = item.number("portion_count", MAX_AMOUNT);
                let details = self.load("recipes", row.recipe_id, recipe).await?;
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

    pub async fn load(
        &mut self,
        collection: &str,
        id: Option<Uuid>,
        parse: fn(Record) -> Details,
    ) -> Result<Details, DiaryError> {
        let Some(id) = id else {
            return Ok(Details::default());
        };
        let path = format!("/{collection}/{id}");
        if let Some(known) = self.cache.0.get(&path) {
            return Ok(known.clone());
        }
        let result = match &mut self.budget {
            None => self.http.find(&path).await,
            Some(0) => return Ok(Details::default()),
            Some(budget) => {
                *budget -= 1;
                self.http.find_once(&path).await
            }
        };
        let details = match result {
            Ok(body) => parse(Record::new(body)),
            Err(DiaryError::Authentication) => return Err(DiaryError::Authentication),
            Err(_) => Details::default(),
        };
        self.cache.0.insert(path, details.clone());
        Ok(details)
    }
}

/// Picks the product entries from the mixed list of latest items and tells whether all rows were
/// readable. Rows of any other type are skipped, as are recipes and quick entries without a type.
/// If no row is readable, the format itself is probably not what we expect.
pub fn logged_products(rows: Vec<Value>) -> Result<(Vec<Logged>, bool), DiaryError> {
    let total = rows.len().min(MAX_ENTRIES);
    let mut unreadable = 0;
    let mut entries = Vec::new();
    for row in rows.into_iter().take(MAX_ENTRIES) {
        let mut row = Record::new(row);
        match row.required::<String>("type").as_deref() {
            Some("product") => match row.logged() {
                Some(entry) => entries.push(entry),
                None => unreadable += 1,
            },
            Some(_) => {}
            None if row.is_untyped_recipe_or_quick() => {}
            None => unreadable += 1,
        }
    }
    if total > 0 && unreadable == total {
        return Err(DiaryError::InvalidResponse);
    }
    Ok((entries, unreadable == 0))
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

pub fn recipe(mut record: Record) -> Details {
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
pub struct Record {
    pub value: Value,
    pub complete: bool,
}

impl Record {
    pub fn new(value: Value) -> Self {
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

    pub fn name(&mut self) -> Option<String> {
        let name = self.text("name");
        self.require(name)
    }

    pub fn id(&mut self, key: &str) -> Option<Uuid> {
        let id = self.optional(key).filter(|id: &Uuid| !id.is_nil());
        self.require(id)
    }

    fn number(&mut self, key: &str, max: f64) -> Option<f64> {
        let value = self
            .optional(key)
            .filter(|value| (0.0..=max).contains(value));
        self.require(value)
    }

    fn time(&mut self) -> Option<DateTime> {
        let at = self
            .optional::<String>("date")
            .and_then(|at| DateTime::strptime(DATE_TIME, &at).ok());
        self.require(at)
    }

    /// A product entry, unless any of its fields is unusable.
    fn logged(&mut self) -> Option<Logged> {
        Some(Logged {
            product_id: self.id("product_id")?,
            amount: self.number("amount", MAX_AMOUNT)?,
            meal: self.required("daytime")?,
            at: self.time()?,
        })
    }

    /// The type of recipes and quick entries is optional. Anything with a product ID is a product.
    fn is_untyped_recipe_or_quick(&mut self) -> bool {
        let absent = |key| self.value.get(key).is_none_or(Value::is_null);
        if !absent("type") || !absent("product_id") {
            return false;
        }
        let has_nutrients = self.value.get("nutrients").is_some_and(Value::is_object);
        let recipe =
            self.id("recipe_id").is_some() && self.number("portion_count", MAX_AMOUNT).is_some();
        recipe || (has_nutrients && self.name().is_some())
    }

    /// A meal belongs to a date, so without the expected date it is unknown.
    fn meal(&mut self, date: Date) -> Option<Meal> {
        let on_date = self.time().filter(|at| at.date() == date);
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
