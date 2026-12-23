//! Offline diary with synthetic data. Deterministic, and nothing is persisted.
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard};

use async_trait::async_trait;
use jiff::{ToSpan, civil::Date};
use uuid::Uuid;

use crate::exercise::{Activity, Exercise, Exercises};
use crate::intake::{Intake, IntakeKind, Intakes, Nutrients};
use crate::recent::{Logged, MAX_ENTRIES, RecentFood, RecentFoods, rank};
use crate::saved::{NameFilter, SavedFoods, SavedKind, SavedMeal, SavedRecipe};
use crate::track::{Kind, Measurement, Measurements, Value};
use crate::{
    Day, DayTotals, Diary, DiaryError, Entries, Entry, Item, Meal, Nutrition, Product, Recipe,
    Unit, Weighing, quick,
};

const fn fixture_id(n: u128) -> Uuid {
    Uuid::from_u128(0x00000000_0000_4000_8000_000000000000 | n)
}

const SKYR: Uuid = fixture_id(0x1);
const BANANA: Uuid = fixture_id(0x2);
const OATS: Uuid = fixture_id(0x3);
const MILK: Uuid = fixture_id(0x4);
const OAT_DRINK: Uuid = fixture_id(0x5);
const EGG: Uuid = fixture_id(0x6);
const BREAD: Uuid = fixture_id(0x7);
const CHICKEN: Uuid = fixture_id(0x8);

/// Days before today, meal, product and amount. Nothing is logged three days ago.
const SAMPLE: [(i64, Meal, Uuid, f64); 10] = [
    (0, Meal::Breakfast, OATS, 50.0),
    (0, Meal::Breakfast, MILK, 200.0),
    (0, Meal::Breakfast, BANANA, 100.0),
    (1, Meal::Lunch, BREAD, 100.0),
    (1, Meal::Dinner, CHICKEN, 300.0),
    (1, Meal::Snack, SKYR, 500.0),
    (2, Meal::Lunch, CHICKEN, 200.0),
    (2, Meal::Dinner, BREAD, 150.0),
    (4, Meal::Breakfast, OATS, 80.0),
    (4, Meal::Breakfast, MILK, 300.0),
];

/// Days before today, hour and kilograms. Two are on one day, and the order is mixed on purpose.
const WEIGHTS: [(i64, i8, f64); 4] = [(1, 7, 79.75), (4, 20, 81.0), (4, 7, 80.25), (6, 7, 80.5)];

/// Days before today, hour, name, minutes and kcal.
const TRAININGS: [(i64, i8, &str, f64, f64); 3] = [
    (0, 7, "Cycling", 30.0, 240.0),
    (0, 8, "Gardening", 45.0, 180.0),
    (1, 8, "Running", 40.0, 420.0),
];

/// Recorded today only.
const ACTIVITY: Activity = Activity {
    steps: Some(6500),
    kcal: Some(210.0),
};

const CHILI: Uuid = fixture_id(0x201);
const PANCAKES: Uuid = fixture_id(0x202);

/// Recipe, name and kcal, protein, carbs and fat per portion.
const RECIPES: [(Uuid, &str, [f64; 4]); 2] = [
    (CHILI, "Bean chili", [420.0, 22.0, 52.0, 10.0]),
    (PANCAKES, "Oat pancakes", [350.0, 18.0, 45.0, 9.0]),
];

/// One part of a saved meal, or a favorite.
#[derive(Clone, Copy)]
enum Saved {
    /// Product and amount.
    Product(Uuid, f64),
    /// Recipe and portions.
    Recipe(Uuid, f64),
    /// Name and kcal.
    Quick(&'static str, f64),
}

const SAVED_MEALS: [(&str, &[Saved]); 2] = [
    (
        "Quick breakfast",
        &[
            Saved::Product(OATS, 60.0),
            Saved::Product(MILK, 250.0),
            Saved::Product(BANANA, 120.0),
        ],
    ),
    (
        "Lunch box",
        &[
            Saved::Product(BREAD, 100.0),
            Saved::Recipe(CHILI, 0.5),
            Saved::Quick("Dressing", 90.0),
        ],
    ),
];

const FAVORITES: [Saved; 2] = [Saved::Product(SKYR, 200.0), Saved::Recipe(CHILI, 1.5)];

struct Food {
    product: Product,
    aliases: &'static str,
}

/// In-memory [`Diary`] with a small catalogue, one breakfast on `today`, a few earlier meals, some
/// weight measurements, a little exercise and a few saved foods.
pub struct Demo {
    today: Date,
    foods: Vec<Food>,
    entries: Mutex<Vec<Entry>>,
    measurements: Mutex<Vec<Measurement>>,
    water: Mutex<BTreeMap<Date, u32>>,
}

impl Demo {
    pub fn new(today: Date) -> Self {
        let entries = (0x101..)
            .zip(SAMPLE)
            .filter_map(|(n, (days_ago, meal, product_id, amount))| {
                Some(Entry {
                    id: fixture_id(n),
                    item: Item::Product { product_id, amount },
                    meal,
                    date: today.checked_sub(days_ago.days()).ok()?,
                })
            })
            .collect();
        let weights = WEIGHTS
            .into_iter()
            .map(|(days_ago, hour, kg)| (days_ago, hour, Value::Weight { kg }));
        let trainings = TRAININGS
            .into_iter()
            .map(|(days_ago, hour, name, minutes, kcal)| {
                let name = name.to_owned();
                let value = Value::Training {
                    name,
                    minutes,
                    kcal,
                };
                (days_ago, hour, value)
            });
        let measurements = (0x301..)
            .zip(weights.chain(trainings))
            .filter_map(|(n, (days_ago, hour, value))| {
                let date = today.checked_sub(days_ago.days()).ok()?;
                Some(Measurement {
                    id: fixture_id(n),
                    at: date.at(hour, 0, 0, 0),
                    value,
                })
            })
            .collect();
        Self {
            today,
            foods: catalogue(),
            entries: Mutex::new(entries),
            measurements: Mutex::new(measurements),
            water: Mutex::default(),
        }
    }

    fn find(&self, id: Uuid) -> Result<&Product, DiaryError> {
        self.foods
            .iter()
            .map(|food| &food.product)
            .find(|product| product.id == id)
            .ok_or(DiaryError::NotFound)
    }

    fn saved(&self, saved: Saved) -> Result<Intake, DiaryError> {
        self.intake(&match saved {
            Saved::Product(product_id, amount) => Item::Product { product_id, amount },
            Saved::Recipe(recipe_id, portions) => Item::Recipe {
                recipe_id,
                portions,
            },
            Saved::Quick(name, kcal) => Item::Quick {
                name: name.to_owned(),
                kcal,
                protein_g: None,
                carbs_g: None,
                fat_g: None,
            },
        })
    }

    fn intake(&self, item: &Item) -> Result<Intake, DiaryError> {
        Ok(match item {
            Item::Product { product_id, amount } => {
                Intake::of_product(self.find(*product_id)?, *amount)
            }
            Item::Recipe {
                recipe_id,
                portions,
            } => Intake::of_recipe(&find_recipe(*recipe_id)?, *portions),
            Item::Quick {
                name,
                kcal,
                protein_g,
                carbs_g,
                fat_g,
            } => Intake {
                name: Some(name.clone()),
                nutrients: Nutrients {
                    kcal: Some(*kcal),
                    protein_g: *protein_g,
                    carbs_g: *carbs_g,
                    fat_g: *fat_g,
                },
                ..Intake::new(IntakeKind::Quick)
            },
        })
    }

    /// Whether [`Diary::add`] accepts the item.
    fn check(&self, item: &Item) -> Result<(), DiaryError> {
        let is_quantity = |value: f64| value.is_finite() && value > 0.0;
        let valid = match item {
            Item::Product { product_id, amount } => {
                self.find(*product_id).map(|_| is_quantity(*amount))?
            }
            Item::Recipe {
                recipe_id,
                portions,
            } => find_recipe(*recipe_id).map(|_| is_quantity(*portions))?,
            Item::Quick { .. } => quick::is_valid(item),
        };
        valid.then_some(()).ok_or(DiaryError::Rejected)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Vec<Entry>>, DiaryError> {
        self.entries.lock().map_err(|_| DiaryError::Unavailable)
    }

    fn lock_measurements(&self) -> Result<MutexGuard<'_, Vec<Measurement>>, DiaryError> {
        self.measurements
            .lock()
            .map_err(|_| DiaryError::Unavailable)
    }
}

#[async_trait]
impl Diary for Demo {
    async fn day(&self, date: Date) -> Result<Day, DiaryError> {
        let mut consumed = Nutrition::default();
        for entry in self.lock()?.iter().filter(|entry| entry.date == date) {
            let eaten = self.intake(&entry.item)?.nutrients;
            consumed.kcal += eaten.kcal.unwrap_or_default();
            consumed.protein_g += eaten.protein_g.unwrap_or_default();
            consumed.carbs_g += eaten.carbs_g.unwrap_or_default();
            consumed.fat_g += eaten.fat_g.unwrap_or_default();
        }
        Ok(Day {
            date,
            consumed,
            goal: Some(nutrition([2000.0, 125.0, 240.0, 60.0])),
            water_ml: self
                .water
                .lock()
                .map_err(|_| DiaryError::Unavailable)?
                .get(&date)
                .copied(),
        })
    }

    async fn nutrients_daily(&self, start: Date, end: Date) -> Result<Vec<DayTotals>, DiaryError> {
        let dates: BTreeSet<Date> = self
            .lock()?
            .iter()
            .map(|entry| entry.date)
            .filter(|date| (start..=end).contains(date))
            .collect();
        let mut rows = Vec::with_capacity(dates.len());
        for date in dates {
            let day = self.day(date).await?;
            rows.push(DayTotals {
                date,
                consumed: day.consumed,
                kcal_goal: day.goal.map(|goal| goal.kcal),
            });
        }
        Ok(rows)
    }

    async fn weighings(&self, start: Date, end: Date) -> Result<Vec<Weighing>, DiaryError> {
        let measurements = self.lock_measurements()?;
        let weighings = measurements.iter().filter_map(|row| match row.value {
            Value::Weight { kg } => Some(Weighing { at: row.at, kg }),
            Value::Training { .. } => None,
        });
        Ok(weighings
            .filter(|row| (start..=end).contains(&row.at.date()))
            .collect())
    }

    /// Every query word must start a word of the name or an alias.
    async fn search(&self, query: &str) -> Result<Vec<Product>, DiaryError> {
        let wanted = words(query);
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let matches = |food: &&Food| {
            let known = words(&format!("{} {}", food.product.name, food.aliases));
            wanted
                .iter()
                .all(|want| known.iter().any(|word| word.starts_with(want)))
        };
        Ok(self
            .foods
            .iter()
            .filter(matches)
            .map(|food| food.product.clone())
            .collect())
    }

    async fn product(&self, id: Uuid) -> Result<Product, DiaryError> {
        self.find(id).cloned()
    }

    async fn recipe(&self, id: Uuid) -> Result<Recipe, DiaryError> {
        find_recipe(id)
    }

    async fn entries(&self, date: Date) -> Result<Entries, DiaryError> {
        let entries = self.lock()?;
        Ok(Entries {
            rows: entries.iter().filter(|e| e.date == date).cloned().collect(),
            other_ids: Vec::new(),
            retimed_ids: Vec::new(),
            complete: true,
        })
    }

    async fn intakes(&self, date: Date) -> Result<Intakes, DiaryError> {
        let entries = self
            .entries(date)
            .await?
            .rows
            .iter()
            .map(|entry| {
                Ok(Intake {
                    meal: Some(entry.meal),
                    ..self.intake(&entry.item)?
                })
            })
            .collect::<Result<_, DiaryError>>()?;
        Ok(Intakes {
            complete: true,
            entries,
        })
    }

    async fn exercises(&self, date: Date) -> Result<Exercises, DiaryError> {
        let listed = self.measurements(Kind::Training, date).await?;
        let trainings = listed
            .rows
            .into_iter()
            .filter_map(|row| match row.value {
                Value::Training {
                    name,
                    minutes,
                    kcal,
                } => Some(Exercise {
                    name,
                    minutes,
                    kcal,
                }),
                Value::Weight { .. } => None,
            })
            .collect();
        Ok(Exercises {
            trainings,
            activity: (date == self.today).then_some(ACTIVITY),
        })
    }

    async fn recent_foods(&self, meal: Option<Meal>) -> Result<RecentFoods, DiaryError> {
        // New entries are appended, so on the same date the later one is newer.
        let mut latest: Vec<_> = self.lock()?.iter().rev().cloned().collect();
        latest.sort_by_key(|entry| Reverse(entry.date));
        // Recipes are left out only after counting towards the limit.
        let entries = latest
            .into_iter()
            .take(MAX_ENTRIES)
            .filter_map(|entry| match entry.item {
                Item::Product { product_id, amount } => Some(Logged {
                    product_id,
                    amount,
                    meal: entry.meal,
                    at: entry.date.at(0, 0, 0, 0),
                }),
                Item::Recipe { .. } | Item::Quick { .. } => None,
            })
            .collect();
        let products = rank(entries, meal)
            .into_iter()
            .map(|usage| {
                let product = self.find(usage.product_id)?.clone();
                Ok(RecentFood::new(product, usage))
            })
            .collect::<Result<_, DiaryError>>()?;
        Ok(RecentFoods {
            complete: true,
            products,
        })
    }

    /// The fixtures stay below [`crate::saved::MAX_SAVED`], so nothing is ever cut off.
    async fn saved_foods(
        &self,
        kind: SavedKind,
        name: Option<&str>,
    ) -> Result<SavedFoods, DiaryError> {
        let filter = NameFilter::new(name);
        Ok(match kind {
            SavedKind::Meals => {
                let meals = SAVED_MEALS
                    .into_iter()
                    .filter(|(name, _)| filter.matches(Some(name)))
                    .map(|(name, items)| {
                        let items = items.iter().map(|item| self.saved(*item));
                        Ok(SavedMeal {
                            name: Some(name.to_owned()),
                            items: items.collect::<Result<_, DiaryError>>()?,
                        })
                    })
                    .collect::<Result<_, DiaryError>>()?;
                SavedFoods::meals(true, meals)
            }
            SavedKind::Recipes => {
                let recipes = RECIPES
                    .into_iter()
                    .filter(|(_, name, _)| filter.matches(Some(name)))
                    .map(|(recipe_id, name, per_portion)| SavedRecipe {
                        recipe_id,
                        name: Some(name.to_owned()),
                        per_portion: nutrition(per_portion).into(),
                    })
                    .collect();
                SavedFoods::recipes(true, recipes)
            }
            SavedKind::Favorites => {
                let mut favorites = FAVORITES
                    .into_iter()
                    .map(|favorite| self.saved(favorite))
                    .collect::<Result<Vec<_>, _>>()?;
                favorites.retain(|row| filter.matches(row.name.as_deref()));
                SavedFoods::favorites(true, favorites)
            }
        })
    }

    /// Adds all entries or none.
    async fn add(&self, entries: &[Entry]) -> Result<(), DiaryError> {
        let mut stored = self.lock()?;
        for (i, entry) in entries.iter().enumerate() {
            self.check(&entry.item)?;
            if stored.iter().chain(&entries[..i]).any(|e| e.id == entry.id) {
                return Err(DiaryError::Rejected);
            }
        }
        stored.extend_from_slice(entries);
        Ok(())
    }

    /// Removes all entries or, if any id is unknown, none.
    async fn remove(&self, ids: &[Uuid]) -> Result<(), DiaryError> {
        let mut stored = self.lock()?;
        if !ids.iter().all(|id| stored.iter().any(|e| e.id == *id)) {
            return Err(DiaryError::Rejected);
        }
        stored.retain(|e| !ids.contains(&e.id));
        Ok(())
    }

    async fn measurements(&self, kind: Kind, date: Date) -> Result<Measurements, DiaryError> {
        let stored = self.lock_measurements()?;
        let listed = |row: &&Measurement| row.value.kind() == kind && row.at.date() == date;
        Ok(Measurements {
            rows: stored.iter().filter(listed).cloned().collect(),
            ..Measurements::default()
        })
    }

    async fn water(&self, date: Date) -> Result<u32, DiaryError> {
        Ok(self
            .water
            .lock()
            .map_err(|_| DiaryError::Unavailable)?
            .get(&date)
            .copied()
            .unwrap_or_default())
    }

    async fn set_water(&self, at: jiff::civil::DateTime, total_ml: u32) -> Result<(), DiaryError> {
        self.water
            .lock()
            .map_err(|_| DiaryError::Unavailable)?
            .insert(at.date(), total_ml);
        Ok(())
    }

    async fn record(&self, measurement: &Measurement) -> Result<(), DiaryError> {
        let mut stored = self.lock_measurements()?;
        if !measurement.is_valid() || stored.iter().any(|row| row.id == measurement.id) {
            return Err(DiaryError::Rejected);
        }
        stored.push(measurement.clone());
        Ok(())
    }

    async fn erase(&self, kind: Kind, id: Uuid) -> Result<(), DiaryError> {
        let mut stored = self.lock_measurements()?;
        let position = stored
            .iter()
            .position(|row| row.id == id && row.value.kind() == kind)
            .ok_or(DiaryError::Rejected)?;
        stored.remove(position);
        Ok(())
    }
}

fn find_recipe(id: Uuid) -> Result<Recipe, DiaryError> {
    let (id, name, per_portion) = RECIPES
        .into_iter()
        .find(|(recipe, ..)| *recipe == id)
        .ok_or(DiaryError::RecipeNotFound)?;
    Ok(Recipe {
        id,
        name: name.to_owned(),
        per_portion: nutrition(per_portion),
    })
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn nutrition([kcal, protein_g, carbs_g, fat_g]: [f64; 4]) -> Nutrition {
    Nutrition {
        kcal,
        protein_g,
        carbs_g,
        fat_g,
    }
}

/// Values are kcal, protein, carbs and fat per 100 g or 100 ml.
#[rustfmt::skip]
fn catalogue() -> Vec<Food> {
    use Unit::{G, Ml};
    [
        (SKYR, "Skyr Natur", "plain natural yogurt joghurt", G, [63.0, 11.0, 4.0, 0.2]),
        (BANANA, "Banana", "banane bananen", G, [89.0, 1.1, 22.8, 0.3]),
        (OATS, "Haferflocken", "rolled oats oatmeal porridge", G, [372.0, 13.5, 58.7, 7.0]),
        (MILK, "Milk 1.5%", "milch low fat fettarm", Ml, [47.0, 3.4, 4.9, 1.5]),
        (OAT_DRINK, "Oat Drink", "oat milk hafermilch haferdrink milch", Ml, [46.0, 1.0, 6.7, 1.5]),
        (EGG, "Egg", "ei eier", G, [143.0, 12.6, 0.7, 9.5]),
        (BREAD, "Vollkornbrot", "wholegrain bread brot", G, [210.0, 7.0, 38.0, 1.5]),
        (CHICKEN, "Chicken Breast", "hähnchenbrust haehnchenbrust huhn", G, [114.0, 23.0, 0.0, 2.4]),
    ]
    .into_iter()
    .map(|(id, name, aliases, unit, per_100)| Food {
        product: Product {
            id,
            name: name.to_owned(),
            brand: None,
            unit,
            per_100: nutrition(per_100),
        },
        aliases,
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn today() -> Date {
        Date::new(2026, 1, 15).unwrap()
    }

    fn entry(id: u128, product_id: Uuid, amount: f64, date: Date) -> Entry {
        Entry {
            id: Uuid::from_u128(id),
            item: Item::Product { product_id, amount },
            meal: Meal::Snack,
            date,
        }
    }

    fn recipe(id: u128, recipe_id: Uuid, portions: f64, date: Date) -> Entry {
        Entry {
            item: Item::Recipe {
                recipe_id,
                portions,
            },
            ..entry(id, SKYR, 1.0, date)
        }
    }

    fn assert_nutrition(actual: Nutrition, expected: [f64; 4]) {
        let actual = [actual.kcal, actual.protein_g, actual.carbs_g, actual.fat_g];
        for (a, e) in actual.iter().zip(expected) {
            assert!((a - e).abs() < 1e-9, "{actual:?} != {expected:?}");
        }
    }

    #[tokio::test]
    async fn search_matches_names_and_aliases_in_both_languages() {
        let demo = Demo::new(today());
        for (query, expected) in [
            ("Skyr Natur", vec![SKYR]),
            ("plain skyr", vec![SKYR]),
            ("Banana", vec![BANANA]),
            ("BANANE", vec![BANANA]),
            ("Haferflocken", vec![OATS]),
            ("rolled oats", vec![OATS]),
            ("milk", vec![MILK, OAT_DRINK]),
            ("Milch", vec![MILK, OAT_DRINK]),
            ("Hähnchen", vec![CHICKEN]),
            ("ei", vec![EGG]),
            ("pizza", vec![]),
            ("  ", vec![]),
        ] {
            let found = demo.search(query).await.unwrap();
            let ids: Vec<_> = found.iter().map(|p| p.id).collect();
            assert_eq!(ids, expected, "query {query:?}");
        }
    }

    #[tokio::test]
    async fn products_are_stable_and_use_their_base_unit() {
        let demo = Demo::new(today());
        let milk = demo.product(MILK).await.unwrap();
        assert_eq!(milk.id.to_string(), "00000000-0000-4000-8000-000000000004");
        assert_eq!(milk.unit, Unit::Ml);
        assert_nutrition(milk.per_100, [47.0, 3.4, 4.9, 1.5]);
        assert_eq!(demo.product(OATS).await.unwrap().unit, Unit::G);
        assert_eq!(demo.product(Uuid::nil()).await, Err(DiaryError::NotFound));
    }

    #[tokio::test]
    async fn daily_totals_cover_both_boundaries_and_skip_empty_days() {
        let demo = Demo::new(today());
        let ago = |days: i64| today().checked_sub(days.days()).unwrap();
        for (start, end, expected) in [
            (ago(4), today(), vec![ago(4), ago(2), ago(1), today()]),
            (ago(2), ago(1), vec![ago(2), ago(1)]),
            (ago(3), ago(3), vec![]),
        ] {
            let rows = demo.nutrients_daily(start, end).await.unwrap();
            let dates: Vec<_> = rows.iter().map(|row| row.date).collect();
            assert_eq!(dates, expected);
            for row in rows {
                let day = demo.day(row.date).await.unwrap();
                assert_eq!(row.consumed, day.consumed);
                assert_eq!(row.kcal_goal, Some(2000.0));
            }
        }
    }

    #[tokio::test]
    async fn starts_with_one_breakfast_today() {
        let demo = Demo::new(today());
        let entries = demo.entries(today()).await.unwrap().rows;
        assert_eq!(entries.len(), 3);
        assert!(entries.iter().all(|e| e.meal == Meal::Breakfast));
        let day = demo.day(today()).await.unwrap();
        assert_nutrition(day.consumed, [369.0, 14.65, 61.95, 6.8]);

        let tomorrow = today().tomorrow().unwrap();
        assert!(demo.entries(tomorrow).await.unwrap().rows.is_empty());
        let day = demo.day(tomorrow).await.unwrap();
        assert_eq!(day.date, tomorrow);
        assert_eq!(day.consumed, Nutrition::default());
    }

    #[tokio::test]
    async fn intakes_describe_each_entry_scaled_to_its_amount() {
        let demo = Demo::new(today());
        let intakes = demo.intakes(today()).await.unwrap();
        assert!(intakes.complete);
        let ids: Vec<_> = intakes.entries.iter().map(|row| row.product_id).collect();
        assert_eq!(ids, [Some(OATS), Some(MILK), Some(BANANA)]);
        let oats = &intakes.entries[0];
        assert_eq!(oats.name.as_deref(), Some("Haferflocken"));
        assert_eq!((oats.amount, oats.unit), (Some(50.0), Some(Unit::G)));
        assert_eq!(oats.nutrients.kcal, Some(186.0));
        assert_eq!(oats.nutrients.protein_g, Some(6.75));

        let empty = demo.intakes(today().tomorrow().unwrap()).await.unwrap();
        assert!(empty.complete && empty.entries.is_empty());
    }

    #[tokio::test]
    async fn recent_foods_rank_the_sample_and_follow_new_entries() {
        let demo = Demo::new(today());
        let ids = |recent: &RecentFoods| -> Vec<_> {
            assert!(recent.complete);
            recent.products.iter().map(|row| row.product.id).collect()
        };
        let all = demo.recent_foods(None).await.unwrap();
        assert_eq!(ids(&all), [MILK, OATS, CHICKEN, BREAD, BANANA, SKYR]);

        let dinner = demo.recent_foods(Some(Meal::Dinner)).await.unwrap();
        assert_eq!(ids(&dinner), [CHICKEN, BREAD]);
        let chicken = &dinner.products[0];
        assert_eq!(chicken.product, demo.product(CHICKEN).await.unwrap());
        assert_eq!((chicken.last_amount, chicken.times_logged), (300.0, 1));
        assert_eq!(chicken.last_logged, today().yesterday().unwrap());

        // Of two entries on one date, the one added later is the last.
        let snacks = [
            entry(1, SKYR, 150.0, today()),
            entry(2, SKYR, 90.0, today()),
        ];
        demo.add(&snacks).await.unwrap();
        let snack = demo.recent_foods(Some(Meal::Snack)).await.unwrap();
        let skyr = &snack.products[0];
        assert_eq!((skyr.last_amount, skyr.times_logged), (90.0, 3));
    }

    #[tokio::test]
    async fn recent_foods_ignore_all_but_the_last_100_entries() {
        let demo = Demo::new(today());
        let tomorrow = today().tomorrow().unwrap();
        let new: Vec<_> = (1..=100).map(|n| entry(n, EGG, 60.0, tomorrow)).collect();
        demo.add(&new).await.unwrap();
        // A recipe is never returned, but on an even later date it takes the place of an egg.
        let last = recipe(101, CHILI, 1.0, tomorrow.tomorrow().unwrap());
        demo.add(std::slice::from_ref(&last)).await.unwrap();
        let recent = demo.recent_foods(None).await.unwrap();
        assert_eq!(recent.products.len(), 1);
        assert_eq!(recent.products[0].times_logged, 99);
        demo.remove(&[last.id]).await.unwrap();
        let recent = demo.recent_foods(None).await.unwrap();
        assert_eq!(recent.products.len(), 1);
        assert_eq!(recent.products[0].times_logged, 100);
        let breakfast = demo.recent_foods(Some(Meal::Breakfast)).await.unwrap();
        assert_eq!(breakfast.products, []);
    }

    #[tokio::test]
    async fn saved_foods_cover_every_kind_and_respect_the_filter() {
        let demo = Demo::new(today());
        for (kind, name, expected) in [
            (SavedKind::Meals, None, vec!["Quick breakfast", "Lunch box"]),
            (SavedKind::Meals, Some("LUNCH"), vec!["Lunch box"]),
            (SavedKind::Meals, Some("dressing"), vec![]),
            (SavedKind::Recipes, None, vec!["Bean chili", "Oat pancakes"]),
            (SavedKind::Recipes, Some("oat"), vec!["Oat pancakes"]),
            (SavedKind::Recipes, Some("pizza"), vec![]),
            (SavedKind::Favorites, None, vec!["Skyr Natur", "Bean chili"]),
            (SavedKind::Favorites, Some("chili"), vec!["Bean chili"]),
            (SavedKind::Favorites, Some("pizza"), vec![]),
        ] {
            let saved = demo.saved_foods(kind, name).await.unwrap();
            assert!(saved.complete);
            let meals = saved.meals.into_iter().flatten().map(|row| row.name);
            let recipes = saved.recipes.into_iter().flatten().map(|row| row.name);
            let favorites = saved.favorites.into_iter().flatten().map(|row| row.name);
            let names: Vec<_> = meals.chain(recipes).chain(favorites).flatten().collect();
            assert_eq!(names, expected, "{kind:?} {name:?}");
        }
    }

    #[tokio::test]
    async fn add_and_remove_update_the_matching_day() {
        let demo = Demo::new(today());
        let other = Date::new(2020, 2, 29).unwrap();
        let now = entry(1, SKYR, 150.0, today());
        let past = entry(2, MILK, 250.0, other);
        demo.add(&[now.clone(), past.clone()]).await.unwrap();

        let consumed = demo.day(today()).await.unwrap().consumed;
        assert_nutrition(consumed, [463.5, 31.15, 67.95, 7.1]);
        assert_eq!(demo.entries(other).await.unwrap().rows, vec![past]);
        let consumed = demo.day(other).await.unwrap().consumed;
        assert_nutrition(consumed, [117.5, 8.5, 12.25, 3.75]);

        demo.remove(&[now.id]).await.unwrap();
        let consumed = demo.day(today()).await.unwrap().consumed;
        assert_nutrition(consumed, [369.0, 14.65, 61.95, 6.8]);
        assert_eq!(demo.entries(other).await.unwrap().rows.len(), 1);
    }

    #[tokio::test]
    async fn recipes_count_per_portion() {
        let demo = Demo::new(today());
        let chili = demo.recipe(CHILI).await.unwrap();
        assert_eq!((chili.id, chili.name.as_str()), (CHILI, "Bean chili"));
        assert_nutrition(chili.per_portion, [420.0, 22.0, 52.0, 10.0]);
        assert_eq!(demo.recipe(SKYR).await, Err(DiaryError::RecipeNotFound));

        let tomorrow = today().tomorrow().unwrap();
        let batch = [
            recipe(1, CHILI, 1.5, tomorrow),
            entry(2, MILK, 100.0, tomorrow),
        ];
        demo.add(&batch).await.unwrap();
        assert_eq!(demo.entries(tomorrow).await.unwrap().rows, batch);
        let consumed = demo.day(tomorrow).await.unwrap().consumed;
        assert_nutrition(consumed, [677.0, 36.4, 82.9, 16.5]);
        let intakes = demo.intakes(tomorrow).await.unwrap().entries;
        assert_eq!(
            intakes[0],
            Intake {
                meal: Some(Meal::Snack),
                ..Intake::of_recipe(&chili, 1.5)
            }
        );
        demo.remove(&[batch[0].id]).await.unwrap();
        assert_eq!(demo.entries(tomorrow).await.unwrap().rows, batch[1..]);
    }

    #[tokio::test]
    async fn measurements_are_recorded_listed_and_erased_by_kind() {
        let demo = Demo::new(today());
        let weight = Measurement {
            id: Uuid::from_u128(1),
            at: today().at(12, 0, 0, 0),
            value: Value::Weight { kg: 80.0 },
        };
        let training = Measurement {
            id: Uuid::from_u128(2),
            value: Value::Training {
                name: "Rowing".into(),
                minutes: 30.0,
                kcal: 200.0,
            },
            ..weight.clone()
        };
        let list = async |kind| demo.measurements(kind, today()).await.unwrap();
        let before = (list(Kind::Weight).await, list(Kind::Training).await);
        assert_eq!((before.0.rows.len(), before.1.rows.len()), (0, 2));

        demo.record(&weight).await.unwrap();
        demo.record(&training).await.unwrap();
        assert_eq!(list(Kind::Weight).await.rows, std::slice::from_ref(&weight));
        assert_eq!(list(Kind::Training).await.rows[2], training);
        let weighed = demo.weighings(today(), today()).await.unwrap();
        assert_eq!((weighed.len(), weighed[0].kg), (1, 80.0));
        let shown = demo.exercises(today()).await.unwrap().trainings;
        assert_eq!((shown.len(), shown[2].name.as_str()), (3, "Rowing"));

        let invalid = Measurement {
            id: Uuid::from_u128(3),
            value: Value::Weight { kg: 0.0 },
            ..weight.clone()
        };
        let rejected = Err(DiaryError::Rejected);
        for bad in [&weight, &invalid] {
            assert_eq!(demo.record(bad).await, rejected);
        }
        assert_eq!(demo.erase(Kind::Training, weight.id).await, rejected);
        assert_eq!(demo.erase(Kind::Weight, invalid.id).await, rejected);
        demo.erase(Kind::Weight, weight.id).await.unwrap();
        demo.erase(Kind::Training, training.id).await.unwrap();
        assert_eq!(
            (list(Kind::Weight).await, list(Kind::Training).await),
            before
        );
    }

    #[tokio::test]
    async fn invalid_batches_change_nothing() {
        let demo = Demo::new(today());
        let before = demo.entries(today()).await.unwrap().rows;
        let good = entry(1, SKYR, 150.0, today());
        let quick = Entry {
            item: Item::Quick {
                name: "Cake\n".into(),
                kcal: 250.0,
                protein_g: None,
                carbs_g: None,
                fat_g: None,
            },
            ..entry(2, SKYR, 1.0, today())
        };
        for (bad, error) in [
            (quick, DiaryError::Rejected),
            (recipe(2, SKYR, 1.0, today()), DiaryError::RecipeNotFound),
            (recipe(2, CHILI, 0.0, today()), DiaryError::Rejected),
            (
                recipe(2, CHILI, f64::INFINITY, today()),
                DiaryError::Rejected,
            ),
            (entry(2, Uuid::nil(), 1.0, today()), DiaryError::NotFound),
            (entry(2, SKYR, 0.0, today()), DiaryError::Rejected),
            (entry(2, SKYR, f64::NAN, today()), DiaryError::Rejected),
            (good.clone(), DiaryError::Rejected),
            (before[0].clone(), DiaryError::Rejected),
        ] {
            assert_eq!(demo.add(&[good.clone(), bad]).await, Err(error));
            assert_eq!(demo.entries(today()).await.unwrap().rows, before);
        }
        let removed = demo.remove(&[before[0].id, Uuid::nil()]).await;
        assert_eq!(removed, Err(DiaryError::Rejected));
        assert_eq!(demo.entries(today()).await.unwrap().rows, before);
    }
}
