//! Review a short range of days. Only logged days before today count towards the summary.
use std::collections::BTreeMap;

use jiff::{ToSpan, civil::Date};
use serde::Serialize;

use crate::{DayTotals, Diary, DiaryError, Nutrition};

/// Longest accepted period, counting both boundaries.
pub const MAX_DAYS: usize = 31;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PeriodError {
    #[error("start must not be after end")]
    Reversed,
    #[error("end must not be in the future")]
    FutureEnd,
    #[error("use at most 31 days")]
    TooLong,
    #[error(transparent)]
    Diary(#[from] DiaryError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DayStatus {
    Logged,
    Missing,
    InProgress,
}

#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct PeriodDay {
    #[schemars(with = "String", extend("format" = "date"))]
    pub date: Date,
    pub status: DayStatus,
    pub consumed: Option<Nutrition>,
    pub kcal_goal: Option<f64>,
}

/// Excludes today and missing days.
#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct PeriodSummary {
    pub logged_days: usize,
    /// Per logged day. Null without logged days.
    pub average: Option<Nutrition>,
    /// Logged days reaching protein_goal_g. Null without a goal.
    pub protein_goal_days: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, schemars::JsonSchema)]
pub struct Period {
    #[schemars(with = "String", extend("format" = "date"))]
    pub start: Date,
    #[schemars(with = "String", extend("format" = "date"))]
    pub end: Date,
    pub days: Vec<PeriodDay>,
    /// Goal on the end date, applied to every day. It is not historical.
    pub protein_goal_g: Option<f64>,
    pub summary: PeriodSummary,
}

/// Validates the range, then makes at most two diary reads. `today` is the user's local date.
pub async fn review(
    diary: &dyn Diary,
    start: Date,
    end: Date,
    today: Date,
) -> Result<Period, PeriodError> {
    let dates = dates(start, end, today)?;
    let rows = by_date(diary.nutrients_daily(start, end).await?, start, end)?;
    let protein_goal_g = diary.day(end).await?.goal.map(|goal| goal.protein_g);
    let days: Vec<_> = dates
        .into_iter()
        .map(|date| {
            let row = rows.get(&date);
            PeriodDay {
                date,
                status: match row {
                    _ if date == today => DayStatus::InProgress,
                    Some(_) => DayStatus::Logged,
                    None => DayStatus::Missing,
                },
                consumed: row.map(|row| row.consumed),
                kcal_goal: row.and_then(|row| row.kcal_goal),
            }
        })
        .collect();
    let summary = summarize(&days, protein_goal_g)?;
    Ok(Period {
        start,
        end,
        days,
        protein_goal_g,
        summary,
    })
}

fn dates(start: Date, end: Date, today: Date) -> Result<Vec<Date>, PeriodError> {
    if start > end {
        return Err(PeriodError::Reversed);
    }
    if end > today {
        return Err(PeriodError::FutureEnd);
    }
    let dates: Vec<_> = start
        .series(1.day())
        .take_while(|date| *date <= end)
        .take(MAX_DAYS + 1)
        .collect();
    if dates.len() > MAX_DAYS {
        return Err(PeriodError::TooLong);
    }
    Ok(dates)
}

fn by_date(
    rows: Vec<DayTotals>,
    start: Date,
    end: Date,
) -> Result<BTreeMap<Date, DayTotals>, DiaryError> {
    let mut known = BTreeMap::new();
    for row in rows {
        let Nutrition {
            kcal,
            protein_g,
            carbs_g,
            fat_g,
        } = row.consumed;
        let valid = [kcal, protein_g, carbs_g, fat_g]
            .into_iter()
            .chain(row.kcal_goal)
            .all(|value| value.is_finite() && value >= 0.0);
        let inside = (start..=end).contains(&row.date);
        if !valid || !inside || known.insert(row.date, row).is_some() {
            return Err(DiaryError::InvalidResponse);
        }
    }
    Ok(known)
}

fn summarize(days: &[PeriodDay], protein_goal: Option<f64>) -> Result<PeriodSummary, DiaryError> {
    let logged: Vec<Nutrition> = days
        .iter()
        .filter(|day| day.status == DayStatus::Logged)
        .filter_map(|day| day.consumed)
        .collect();
    let mean =
        |value: fn(&Nutrition) -> f64| logged.iter().map(value).sum::<f64>() / logged.len() as f64;
    let average = (!logged.is_empty()).then(|| Nutrition {
        kcal: mean(|day| day.kcal),
        protein_g: mean(|day| day.protein_g),
        carbs_g: mean(|day| day.carbs_g),
        fat_g: mean(|day| day.fat_g),
    });
    // Finite but absurd values can still overflow the sum.
    if average.is_some_and(|mean| {
        [mean.kcal, mean.protein_g, mean.carbs_g, mean.fat_g]
            .iter()
            .any(|value| !value.is_finite())
    }) {
        return Err(DiaryError::InvalidResponse);
    }
    let reaching = |goal: f64| logged.iter().filter(|day| day.protein_g >= goal).count();
    Ok(PeriodSummary {
        logged_days: logged.len(),
        average,
        protein_goal_days: protein_goal.map(reaching),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    use async_trait::async_trait;
    use uuid::Uuid;

    use super::*;
    use crate::{Day, Entry, Meal, Product, intake::Intakes, recent::RecentFoods};

    struct Fake {
        rows: Vec<DayTotals>,
        protein_goal: Option<f64>,
        reads: AtomicUsize,
    }

    #[async_trait]
    impl Diary for Fake {
        async fn day(&self, date: Date) -> Result<Day, DiaryError> {
            self.reads.fetch_add(1, SeqCst);
            assert_eq!(date, day(10), "the goal comes from the end date");
            Ok(Day {
                date,
                consumed: Nutrition::default(),
                goal: self.protein_goal.map(|protein_g| Nutrition {
                    protein_g,
                    ..Default::default()
                }),
                water_ml: None,
            })
        }
        async fn nutrients_daily(&self, _: Date, _: Date) -> Result<Vec<DayTotals>, DiaryError> {
            self.reads.fetch_add(1, SeqCst);
            Ok(self.rows.clone())
        }
        async fn search(&self, _: &str) -> Result<Vec<Product>, DiaryError> {
            unreachable!()
        }
        async fn product(&self, _: Uuid) -> Result<Product, DiaryError> {
            unreachable!()
        }
        async fn entries(&self, _: Date) -> Result<Vec<Entry>, DiaryError> {
            unreachable!()
        }
        async fn intakes(&self, _: Date) -> Result<Intakes, DiaryError> {
            unreachable!()
        }
        async fn recent_foods(&self, _: Option<Meal>) -> Result<RecentFoods, DiaryError> {
            unreachable!()
        }
        async fn add(&self, _: &[Entry]) -> Result<(), DiaryError> {
            unreachable!()
        }
        async fn remove(&self, _: &[Uuid]) -> Result<(), DiaryError> {
            unreachable!()
        }
    }

    fn day(n: i8) -> Date {
        Date::new(2026, 1, n).unwrap()
    }

    fn row(n: i8, kcal: f64, protein_g: f64) -> DayTotals {
        DayTotals {
            date: day(n),
            consumed: Nutrition {
                kcal,
                protein_g,
                carbs_g: 4.0,
                fat_g: 2.0,
            },
            kcal_goal: Some(2000.0),
        }
    }

    fn fake(rows: Vec<DayTotals>, protein_goal: Option<f64>) -> Fake {
        Fake {
            rows,
            protein_goal,
            reads: AtomicUsize::new(0),
        }
    }

    #[tokio::test]
    async fn averages_exclude_today_and_missing_days_but_include_zero_rows() {
        let zero = DayTotals {
            consumed: Nutrition::default(),
            ..row(8, 0.0, 0.0)
        };
        let diary = fake(
            vec![row(10, 9000.0, 900.0), zero, row(7, 1000.0, 100.0)],
            Some(100.0),
        );
        let period = review(&diary, day(7), day(10), day(10)).await.unwrap();

        let days: Vec<_> = period
            .days
            .iter()
            .map(|d| (d.date, d.status, d.consumed.map(|c| c.kcal), d.kcal_goal))
            .collect();
        assert_eq!(
            days,
            [
                (day(7), DayStatus::Logged, Some(1000.0), Some(2000.0)),
                (day(8), DayStatus::Logged, Some(0.0), Some(2000.0)),
                (day(9), DayStatus::Missing, None, None),
                (day(10), DayStatus::InProgress, Some(9000.0), Some(2000.0)),
            ]
        );
        assert_eq!(period.protein_goal_g, Some(100.0));
        assert_eq!(
            period.summary,
            PeriodSummary {
                logged_days: 2,
                average: Some(Nutrition {
                    kcal: 500.0,
                    protein_g: 50.0,
                    carbs_g: 2.0,
                    fat_g: 1.0,
                }),
                protein_goal_days: Some(1),
            }
        );
        assert_eq!(diary.reads.load(SeqCst), 2);
    }

    #[tokio::test]
    async fn the_end_is_in_progress_only_while_it_is_today() {
        let diary = fake(vec![], None);
        for (today, status) in [
            (day(10), DayStatus::InProgress),
            (day(11), DayStatus::Missing),
        ] {
            let period = review(&diary, day(10), day(10), today).await.unwrap();
            assert_eq!(period.days.len(), 1);
            assert_eq!(period.days[0].status, status);
            assert_eq!(period.days[0].consumed, None);
            assert_eq!(period.protein_goal_g, None);
            assert_eq!(
                period.summary,
                PeriodSummary {
                    logged_days: 0,
                    average: None,
                    protein_goal_days: None,
                }
            );
        }
    }

    #[tokio::test]
    async fn invalid_ranges_never_read_the_diary() {
        let diary = fake(vec![], None);
        let too_early = Date::new(2025, 12, 10).unwrap();
        for (start, end, error) in [
            (day(11), day(10), PeriodError::Reversed),
            (day(10), day(11), PeriodError::FutureEnd),
            (too_early, day(10), PeriodError::TooLong),
            (Date::MIN, day(10), PeriodError::TooLong),
        ] {
            assert_eq!(review(&diary, start, end, day(10)).await, Err(error));
        }
        assert_eq!(diary.reads.load(SeqCst), 0);

        let longest = too_early.tomorrow().unwrap();
        let period = review(&diary, longest, day(10), day(10)).await.unwrap();
        assert_eq!(period.days.len(), MAX_DAYS);
        assert_eq!(period.days[0].date, longest);
        assert_eq!(period.days[MAX_DAYS - 1].date, day(10));
    }

    #[tokio::test]
    async fn inconsistent_rows_are_invalid_responses() {
        let bad_goal = |goal| DayTotals {
            kcal_goal: Some(goal),
            ..row(8, 1.0, 1.0)
        };
        for rows in [
            vec![row(8, 1.0, 1.0), row(8, 1.0, 1.0)],
            vec![row(6, 1.0, 1.0)],
            vec![row(11, 1.0, 1.0)],
            vec![row(8, -1.0, 1.0)],
            vec![row(8, 1.0, f64::NAN)],
            vec![row(8, f64::INFINITY, 1.0)],
            vec![bad_goal(-1.0)],
            vec![bad_goal(f64::NAN)],
            vec![row(8, f64::MAX, 1.0), row(9, f64::MAX, 1.0)],
        ] {
            let diary = fake(rows.clone(), None);
            assert_eq!(
                review(&diary, day(7), day(10), day(12)).await,
                Err(PeriodError::Diary(DiaryError::InvalidResponse)),
                "{rows:?}"
            );
        }
    }
}
