//! Rank the products of the latest diary entries, for ideas based on what was really eaten.
use std::cmp::Reverse;

use jiff::civil::{Date, DateTime};
use serde::Serialize;
use uuid::Uuid;

use crate::{Meal, Product};

/// How many of the latest entries, of any kind, are considered.
pub const MAX_ENTRIES: usize = 100;
/// Most products returned by one call.
pub const MAX_FOODS: usize = 15;

/// One logged product, before its details are known.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Logged {
    pub product_id: Uuid,
    pub amount: f64,
    pub meal: Meal,
    pub at: DateTime,
}

/// How one product was used within the considered entries.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Usage {
    pub product_id: Uuid,
    pub last_amount: f64,
    pub last_logged: Date,
    pub times_logged: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct RecentFood {
    #[serde(flatten)]
    pub product: Product,
    /// In unit.
    pub last_amount: f64,
    #[schemars(with = "String", extend("format" = "date"))]
    pub last_logged: Date,
    pub times_logged: usize,
}

impl RecentFood {
    pub fn new(product: Product, usage: Usage) -> Self {
        Self {
            product,
            last_amount: usage.last_amount,
            last_logged: usage.last_logged,
            times_logged: usage.times_logged,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct RecentFoods {
    /// False if entries or products could not be read.
    pub complete: bool,
    pub products: Vec<RecentFood>,
}

/// Groups the latest [`MAX_ENTRIES`] by product and returns up to [`MAX_FOODS`], most frequent
/// first, then most recent. A given `meal` excludes all others before anything is counted. Entries
/// logged at the same time keep their order, so pass the newest first.
pub fn rank(mut entries: Vec<Logged>, meal: Option<Meal>) -> Vec<Usage> {
    entries.sort_by_key(|entry| Reverse(entry.at));
    entries.truncate(MAX_ENTRIES);
    entries.retain(|entry| meal.is_none_or(|meal| entry.meal == meal));
    let mut usages: Vec<Usage> = Vec::new();
    for entry in entries {
        let known = usages
            .iter_mut()
            .find(|usage| usage.product_id == entry.product_id);
        match known {
            Some(usage) => usage.times_logged += 1,
            None => usages.push(Usage {
                product_id: entry.product_id,
                last_amount: entry.amount,
                last_logged: entry.at.date(),
                times_logged: 1,
            }),
        }
    }
    // The sort is stable, so equally frequent products stay ordered by recency.
    usages.sort_by_key(|usage| Reverse(usage.times_logged));
    usages.truncate(MAX_FOODS);
    usages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logged(product: u128, amount: f64, meal: Meal, day: i8, hour: i8) -> Logged {
        Logged {
            product_id: Uuid::from_u128(product),
            amount,
            meal,
            at: Date::new(2026, 1, day).unwrap().at(hour, 0, 0, 0),
        }
    }

    fn ids(usages: &[Usage]) -> Vec<u128> {
        usages.iter().map(|u| u.product_id.as_u128()).collect()
    }

    #[test]
    fn frequency_ranks_before_recency() {
        let entries = vec![
            logged(1, 10.0, Meal::Dinner, 9, 19),
            logged(2, 20.0, Meal::Dinner, 8, 19),
            logged(3, 30.0, Meal::Dinner, 7, 19),
            logged(3, 35.0, Meal::Dinner, 6, 19),
            logged(4, 40.0, Meal::Dinner, 5, 20),
            logged(4, 45.0, Meal::Dinner, 5, 19),
        ];
        let ranked = rank(entries.clone(), None);
        assert_eq!(ids(&ranked), [3, 4, 1, 2]);
        assert_eq!(
            ranked[0],
            Usage {
                product_id: Uuid::from_u128(3),
                last_amount: 30.0,
                last_logged: Date::new(2026, 1, 7).unwrap(),
                times_logged: 2,
            }
        );
        // The times decide, whatever the order of the entries.
        assert_eq!(rank(entries.into_iter().rev().collect(), None), ranked);
    }

    #[test]
    fn entries_of_the_same_time_keep_their_order() {
        let entries = vec![
            logged(2, 20.0, Meal::Lunch, 9, 0),
            logged(1, 10.0, Meal::Lunch, 9, 0),
            logged(2, 99.0, Meal::Lunch, 9, 0),
            logged(1, 99.0, Meal::Lunch, 9, 0),
        ];
        let ranked = rank(entries, None);
        assert_eq!(ids(&ranked), [2, 1]);
        assert_eq!((ranked[0].last_amount, ranked[1].last_amount), (20.0, 10.0));
    }

    #[test]
    fn other_meals_count_neither_as_frequency_nor_as_last_use() {
        let entries = vec![
            logged(1, 500.0, Meal::Lunch, 9, 12),
            logged(1, 400.0, Meal::Lunch, 8, 12),
            logged(2, 20.0, Meal::Dinner, 7, 19),
            logged(1, 10.0, Meal::Dinner, 6, 19),
        ];
        let ranked = rank(entries, Some(Meal::Dinner));
        assert_eq!(ids(&ranked), [2, 1]);
        assert_eq!((ranked[1].last_amount, ranked[1].times_logged), (10.0, 1));
        assert_eq!(rank(vec![], Some(Meal::Dinner)), []);
    }

    #[test]
    fn at_most_fifteen_products_remain_after_ranking() {
        let mut entries: Vec<_> = (1..=20)
            .map(|n| logged(n, 1.0, Meal::Snack, 9, 20 - n as i8))
            .collect();
        entries.push(logged(20, 1.0, Meal::Snack, 1, 0));
        let ranked = rank(entries, None);
        assert_eq!(ranked.len(), MAX_FOODS);
        assert_eq!(ids(&ranked[..3]), [20, 1, 2]);
    }
}
