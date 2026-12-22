//! Reads saved meals, own recipes and favorites.
//!
//! The lists are known only from the public yazio-mcp client, never verified live.
use std::collections::HashSet;

use butler_core::DiaryError;
use butler_core::intake::{Intake, IntakeKind};
use butler_core::saved::{MAX_SAVED, NameFilter, SavedFoods, SavedKind, SavedMeal, SavedRecipe};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::http::Http;
use crate::intakes::{Cache, LISTS, Loader, Record, recipe};

const MEALS: &str = "/user/meals";
const RECIPES: &str = "/user/recipes";
/// The `id` of a favorite is its own, so only these keys name the product or recipe.
const FAVORITES: [(&str, IntakeKind, &str); 2] = [
    ("/user/favorites/product", IntakeKind::Product, "product_id"),
    ("/user/favorites/recipe", IntakeKind::Recipe, "recipe_id"),
];

/// Most products and recipes requested by one call.
const MAX_DETAILS: usize = 40;

pub async fn read(
    http: &Http,
    kind: SavedKind,
    name: Option<&str>,
) -> Result<SavedFoods, DiaryError> {
    let mut cache = Cache::default();
    let mut loader = Loader::with_budget(http, &mut cache, MAX_DETAILS);
    let filter = NameFilter::new(name);
    match kind {
        SavedKind::Meals => meals(http, &mut loader, &filter).await,
        SavedKind::Recipes => recipes(http, &mut loader, &filter).await,
        SavedKind::Favorites => favorites(http, &mut loader, &filter).await,
    }
}

async fn meals(
    http: &Http,
    loader: &mut Loader<'_>,
    filter: &NameFilter,
) -> Result<SavedFoods, DiaryError> {
    let (rows, mut complete) = readable(http.get(MEALS, &[]).await?, meal)?;
    let mut meals = Vec::new();
    for (name, lists) in rows {
        // Whether an unnamed meal was asked for is unknown.
        complete &= name.is_some();
        if !filter.matches(name.as_deref()) {
            continue;
        }
        if meals.len() == MAX_SAVED {
            complete = false;
            break;
        }
        let items = loader.rows(lists, None).await?;
        complete &= items.complete;
        meals.push(SavedMeal {
            name,
            items: items.entries,
        });
    }
    Ok(SavedFoods::meals(complete, meals))
}

/// The names are only part of the details, so a filter has to load them first.
async fn recipes(
    http: &Http,
    loader: &mut Loader<'_>,
    filter: &NameFilter,
) -> Result<SavedFoods, DiaryError> {
    let (mut ids, mut complete) = readable(http.get(RECIPES, &[]).await?, recipe_id)?;
    let mut seen = HashSet::new();
    ids.retain(|id| seen.insert(*id));
    let mut recipes = Vec::new();
    for recipe_id in ids {
        if recipes.len() == MAX_SAVED {
            complete = false;
            break;
        }
        let details = loader.load("recipes", Some(recipe_id), recipe).await?;
        complete &= details.complete;
        if filter.matches(details.name.as_deref()) {
            recipes.push(SavedRecipe {
                recipe_id,
                name: details.name,
                per_portion: details.nutrients,
            });
        }
    }
    Ok(SavedFoods::recipes(complete, recipes))
}

/// Alternates between products and recipes, so that neither uses up the limits alone. If only one
/// list can be read, it is returned as incomplete.
async fn favorites(
    http: &Http,
    loader: &mut Loader<'_>,
    filter: &NameFilter,
) -> Result<SavedFoods, DiaryError> {
    let mut complete = true;
    let mut rows = Vec::new();
    let mut errors = Vec::new();
    for (path, kind, key) in FAVORITES {
        let list = match http.get(path, &[]).await {
            Ok(list) => readable(list, |row| favorite(row, key)),
            Err(error) => Err(error),
        };
        match list {
            Ok((list, all)) => {
                complete &= all;
                rows.extend(list.into_iter().enumerate().map(|(n, row)| (n, kind, row)));
            }
            Err(DiaryError::Authentication) => return Err(DiaryError::Authentication),
            Err(error) => errors.push(error),
        }
    }
    if let Some(error) = errors.first() {
        if errors.len() == FAVORITES.len() {
            return Err(*error);
        }
        complete = false;
    }
    // The sort is stable, so at each position the product comes first.
    rows.sort_by_key(|(n, ..)| *n);

    let mut favorites: Vec<Intake> = Vec::new();
    for (_, kind, mut row) in rows {
        if favorites.len() == MAX_SAVED {
            complete = false;
            break;
        }
        let favorite = loader.item(kind, &mut row).await?;
        complete &= row.complete;
        if filter.matches(favorite.name.as_deref()) {
            favorites.push(favorite);
        }
    }
    Ok(SavedFoods::favorites(complete, favorites))
}

/// Parses the usable rows and tells whether that were all. If there are rows but none is usable,
/// the format itself is probably not what we expect.
fn readable<T>(
    rows: Vec<Value>,
    parse: impl FnMut(Value) -> Option<T>,
) -> Result<(Vec<T>, bool), DiaryError> {
    let total = rows.len();
    let parsed: Vec<T> = rows.into_iter().filter_map(parse).collect();
    if total > 0 && parsed.is_empty() {
        return Err(DiaryError::InvalidResponse);
    }
    let all = parsed.len() == total;
    Ok((parsed, all))
}

/// Name and item lists. A meal needs at least one of them.
fn meal(row: Value) -> Option<(Option<String>, Map<String, Value>)> {
    let mut row = Record::new(row);
    let name = row.name();
    let Value::Object(lists) = row.value else {
        return None;
    };
    let has_items = LISTS
        .iter()
        .any(|(key, _)| lists.get(*key).is_some_and(Value::is_array));
    (name.is_some() || has_items).then_some((name, lists))
}

fn recipe_id(row: Value) -> Option<Uuid> {
    let id: Uuid = serde_json::from_value(row).ok()?;
    (!id.is_nil()).then_some(id)
}

/// Without its product or recipe, a favorite says nothing.
fn favorite(row: Value, key: &str) -> Option<Record> {
    let mut row = Record::new(row);
    row.id(key).map(|_| row)
}
