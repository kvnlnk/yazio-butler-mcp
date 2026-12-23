//! [`Diary`] adapter for the unofficial YAZIO v15 HTTP API.
//!
//! The API is undocumented, so every response is validated before it is used. Writes are sent at
//! most once: after [`DiaryError::Unavailable`] or [`DiaryError::InvalidResponse`] the outcome is
//! unknown, and callers should read the diary before trying again.
mod http;
mod intakes;
mod saved;
#[cfg(test)]
mod tests;
mod wire;

use std::collections::HashSet;

use async_trait::async_trait;
use butler_core::{
    Day, DayTotals, Diary, DiaryError, Entries, Entry, Item, Meal, Product, Recipe, Weighing,
    exercise::Exercises,
    intake::Intakes,
    quick,
    recent::{MAX_ENTRIES, RecentFoods, rank},
    saved::{SavedFoods, SavedKind},
    track::{Kind, Measurement, Measurements},
};
use jiff::civil::Date;
use reqwest::Method;
use tokio::sync::Mutex;
use uuid::Uuid;

use http::{Credentials, Http};
use intakes::{Cache, Loader};

const BASE_URL: &str = "https://yzapi.yazio.com";
const CONSUMED_ITEMS: &str = "/user/consumed-items";
const LATEST_ITEMS: &str = "/user/consumed-items/latest";
const NUTRIENTS_DAILY: &str = "/user/consumed-items/nutrients-daily";
const WATER: &str = "/user/water-intake";
const WEIGHT: &str = "/user/bodyvalues/weight";
const BODY_VALUES: &str = "/user/bodyvalues";
const EXERCISES: &str = "/user/exercises";
/// Only for removal, which covers custom trainings too.
const TRAININGS: &str = "/user/exercises/trainings";

/// Fixed search parameter, not the user's profile. The public yazio-mcp client defaults to it, and
/// YAZIO may refuse searches without it.
const SEARCH_SEX: &str = "male";

const MAX_SEARCH_RESULTS: usize = 20;
const MAX_QUERY_CHARS: usize = 200;
const MAX_BATCH: usize = 100;
/// Largest amount of a single entry, in g or ml.
const MAX_AMOUNT: f64 = 100_000.0;
/// Most portions of a single new recipe entry.
const MAX_PORTIONS: f64 = 100.0;

/// A signed-in YAZIO user's diary. Logs in lazily, on the first request.
#[derive(Debug)]
pub struct Yazio {
    http: Http,
    country: String,
    locale: String,
    /// Only for recent foods. Writes and undo always read products again.
    recent_products: Mutex<Cache>,
}

impl Yazio {
    /// Creates a client without contacting YAZIO.
    ///
    /// `country` is an uppercase ISO 3166 code such as `DE`, `locale` has the form `de_DE`. Both
    /// select the food database to search. Returns [`DiaryError::Rejected`] for blank credentials
    /// or a malformed region.
    pub fn new(
        username: String,
        password: String,
        client_id: String,
        client_secret: String,
        country: String,
        locale: String,
    ) -> Result<Self, DiaryError> {
        Self::with_base_url(
            BASE_URL,
            username,
            password,
            client_id,
            client_secret,
            country,
            locale,
        )
    }

    fn with_base_url(
        base_url: &str,
        username: String,
        password: String,
        client_id: String,
        client_secret: String,
        country: String,
        locale: String,
    ) -> Result<Self, DiaryError> {
        let credentials = Credentials {
            username,
            password,
            client_id,
            client_secret,
        };
        ensure(credentials.are_present() && is_country(&country) && is_locale(&locale))?;
        Ok(Self {
            http: Http::new(base_url, credentials)?,
            country,
            locale,
            recent_products: Mutex::default(),
        })
    }
}

#[async_trait]
impl Diary for Yazio {
    async fn day(&self, date: Date) -> Result<Day, DiaryError> {
        let query = [("date", date_query(date)?)];
        let summary: wire::DailySummary =
            self.http.get("/user/widgets/daily-summary", &query).await?;
        summary.into_day(date)
    }

    /// The water endpoints and timestamp format have only been tested with mock data.
    async fn water(&self, date: Date) -> Result<u32, DiaryError> {
        let water: wire::Water = self.http.get(WATER, &[("date", date_query(date)?)]).await?;
        water.total()
    }

    async fn set_water(&self, at: jiff::civil::DateTime, total_ml: u32) -> Result<(), DiaryError> {
        ensure(is_valid_date(at.date()) && at.subsec_nanosecond() == 0)?;
        let body = [wire::NewWater {
            date: at.strftime(wire::DATE_TIME).to_string(),
            water_intake: total_ml,
        }];
        self.http.write(Method::POST, WATER, &body).await
    }

    /// Uses an endpoint known only from the public yazio-mcp client, never verified live.
    async fn nutrients_daily(&self, start: Date, end: Date) -> Result<Vec<DayTotals>, DiaryError> {
        let query = [("start", date_query(start)?), ("end", date_query(end)?)];
        let rows: Vec<wire::DailyNutrients> = self.http.get(NUTRIENTS_DAILY, &query).await?;
        rows.into_iter().map(|row| row.into_totals()).collect()
    }

    /// Uses an endpoint known only from the public yazio-mcp client, never verified live.
    async fn weighings(&self, start: Date, end: Date) -> Result<Vec<Weighing>, DiaryError> {
        let query = [("start", date_query(start)?), ("end", date_query(end)?)];
        let rows: Vec<wire::Weight> = self.http.get(WEIGHT, &query).await?;
        rows.into_iter().map(|row| row.into_weighing()).collect()
    }

    async fn search(&self, query: &str) -> Result<Vec<Product>, DiaryError> {
        let query = query.trim();
        ensure(
            !query.is_empty()
                && query.chars().count() <= MAX_QUERY_CHARS
                && !query.contains(char::is_control),
        )?;
        let query = [
            ("query", query.to_owned()),
            ("countries", self.country.clone()),
            ("locales", self.locale.clone()),
            ("sex", SEARCH_SEX.to_owned()),
        ];
        let hits = self.http.get("/products/search", &query).await?;
        wire::search_results(hits, MAX_SEARCH_RESULTS)
    }

    async fn product(&self, id: Uuid) -> Result<Product, DiaryError> {
        ensure(!id.is_nil())?;
        let product: wire::Product = self.http.find(&format!("/products/{id}")).await?;
        product.into_product(id)
    }

    async fn recipe(&self, id: Uuid) -> Result<Recipe, DiaryError> {
        ensure(!id.is_nil())?;
        let recipe = self.http.find(&format!("/recipes/{id}")).await;
        let recipe: wire::Recipe = recipe.map_err(|error| match error {
            DiaryError::NotFound => DiaryError::RecipeNotFound,
            error => error,
        })?;
        recipe.into_recipe(id)
    }

    async fn entries(&self, date: Date) -> Result<Entries, DiaryError> {
        let query = [("date", date_query(date)?)];
        let items: wire::ConsumedItems = self.http.get(CONSUMED_ITEMS, &query).await?;
        items.into_entries(date)
    }

    /// Loads each product or recipe once per call and keeps nothing afterwards.
    async fn intakes(&self, date: Date) -> Result<Intakes, DiaryError> {
        Loader::new(&self.http, &mut Cache::default())
            .intakes(date)
            .await
    }

    /// Uses an endpoint known only from the public yazio-mcp client, never verified live.
    async fn exercises(&self, date: Date) -> Result<Exercises, DiaryError> {
        let query = [("date", date_query(date)?)];
        let exercises: wire::Exercises = self.http.get(EXERCISES, &query).await?;
        exercises.into_exercises()
    }

    /// Uses an endpoint known only from the public yazio-mcp client, never verified live. Product
    /// details are kept for later calls of this method, and nothing else reads them.
    async fn recent_foods(&self, meal: Option<Meal>) -> Result<RecentFoods, DiaryError> {
        let query = [("limit", MAX_ENTRIES.to_string())];
        let rows = self.http.get(LATEST_ITEMS, &query).await?;
        let (entries, complete) = intakes::logged_products(rows)?;
        // Held while loading, so concurrent calls request each product once.
        let mut cache = self.recent_products.lock().await;
        cache.forget_failures();
        Loader::new(&self.http, &mut cache)
            .recent_foods(rank(entries, meal), complete)
            .await
    }

    /// Uses endpoints known only from the public yazio-mcp client, never verified live. Keeps
    /// nothing afterwards, and the name never leaves this process.
    async fn saved_foods(
        &self,
        kind: SavedKind,
        name: Option<&str>,
    ) -> Result<SavedFoods, DiaryError> {
        saved::read(&self.http, kind, name).await
    }

    /// The formats for recipes and quick entries are known only from the public yazio-mcp client,
    /// never verified live.
    async fn add(&self, entries: &[Entry]) -> Result<(), DiaryError> {
        if entries.is_empty() {
            return Ok(());
        }
        ensure(is_valid_batch(entries.iter().map(|entry| entry.id)))?;
        ensure(entries.iter().all(is_valid_entry))?;
        let body = wire::NewItems::new(entries);
        self.http.write(Method::POST, CONSUMED_ITEMS, &body).await
    }

    async fn remove(&self, ids: &[Uuid]) -> Result<(), DiaryError> {
        if ids.is_empty() {
            return Ok(());
        }
        ensure(is_valid_batch(ids.iter().copied()))?;
        self.http.write(Method::DELETE, CONSUMED_ITEMS, ids).await
    }

    /// Uses endpoints known only from the public yazio-mcp client, never verified live.
    async fn measurements(&self, kind: Kind, date: Date) -> Result<Measurements, DiaryError> {
        let query = [("date", date_query(date)?)];
        match kind {
            Kind::Weight => {
                let values: wire::BodyValues = self.http.get(BODY_VALUES, &query).await?;
                Ok(values.into_weights(date))
            }
            Kind::Training => {
                let trainings: wire::Trainings = self.http.get(EXERCISES, &query).await?;
                trainings.into_measurements(date)
            }
        }
    }

    /// Uses formats known only from the public yazio-mcp client, never verified live.
    async fn record(&self, measurement: &Measurement) -> Result<(), DiaryError> {
        ensure(measurement.is_valid())?;
        let path = match measurement.value.kind() {
            Kind::Weight => BODY_VALUES,
            Kind::Training => EXERCISES,
        };
        let body = wire::NewMeasurement::new(measurement);
        self.http.write(Method::POST, path, &body).await
    }

    /// Uses endpoints known only from the public yazio-mcp client, never verified live.
    async fn erase(&self, kind: Kind, id: Uuid) -> Result<(), DiaryError> {
        ensure(!id.is_nil())?;
        let path = match kind {
            Kind::Weight => BODY_VALUES,
            Kind::Training => TRAININGS,
        };
        self.http.write(Method::DELETE, path, &[id]).await
    }
}

/// Rejects invalid caller input before anything is sent.
fn ensure(valid: bool) -> Result<(), DiaryError> {
    valid.then_some(()).ok_or(DiaryError::Rejected)
}

fn is_country(value: &str) -> bool {
    value.len() == 2 && value.bytes().all(|byte| byte.is_ascii_uppercase())
}

fn is_locale(value: &str) -> bool {
    value.split_once('_').is_some_and(|(language, country)| {
        language.len() == 2
            && language.bytes().all(|byte| byte.is_ascii_lowercase())
            && is_country(country)
    })
}

/// Years outside four digits do not format as `YYYY-MM-DD`.
fn is_valid_date(date: Date) -> bool {
    (1..=9999).contains(&date.year())
}

fn date_query(date: Date) -> Result<String, DiaryError> {
    ensure(is_valid_date(date))?;
    Ok(date.to_string())
}

fn is_valid_batch(ids: impl ExactSizeIterator<Item = Uuid>) -> bool {
    let mut seen = HashSet::new();
    ids.len() <= MAX_BATCH && { ids }.all(|id| !id.is_nil() && seen.insert(id))
}

fn is_valid_entry(entry: &Entry) -> bool {
    let is_food = |id: Uuid, quantity: f64, max| !id.is_nil() && quantity > 0.0 && quantity <= max;
    let valid_item = match entry.item {
        Item::Product { product_id, amount } => is_food(product_id, amount, MAX_AMOUNT),
        Item::Recipe {
            recipe_id,
            portions,
        } => is_food(recipe_id, portions, MAX_PORTIONS),
        Item::Quick { .. } => quick::is_valid(&entry.item),
    };
    valid_item && is_valid_date(entry.date)
}
