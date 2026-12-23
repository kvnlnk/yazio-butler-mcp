//! Single measurements, either a weight or a training. Each is shown, stored and sent unchanged.
use std::ops::RangeInclusive;

use jiff::civil::{Date, DateTime};
use serde::de::{Deserialize, Deserializer};
use uuid::Uuid;

use crate::{DiaryError, period::WEIGHT_KG, preview, quick};

const MINUTES: RangeInclusive<f64> = 1.0..=1440.0;
const KCAL: RangeInclusive<f64> = 0.0..=10_000.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Weight,
    Training,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Weight => "weight",
            Self::Training => "training",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Weight {
        kg: f64,
    },
    Training {
        name: String,
        minutes: f64,
        kcal: f64,
    },
}

impl Value {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Weight { .. } => Kind::Weight,
            Self::Training { .. } => Kind::Training,
        }
    }
}

/// Writable only if [`Measurement::is_valid`].
#[derive(Debug, Clone, PartialEq)]
pub struct Measurement {
    pub id: Uuid,
    /// Local time in whole seconds.
    pub at: DateTime,
    pub value: Value,
}

impl Measurement {
    /// Compares the values read back from JSON, allowing a single floating-point
    /// rounding step. Timestamps, IDs and training names must match exactly.
    pub fn unchanged(&self, current: &Measurement) -> bool {
        if self.id != current.id || self.at != current.at {
            return false;
        }
        let close = |a: f64, b: f64| (a - b).abs() <= a.abs() * f64::EPSILON;
        match (&self.value, &current.value) {
            (Value::Weight { kg }, Value::Weight { kg: now }) => close(*kg, *now),
            (
                Value::Training {
                    name,
                    minutes,
                    kcal,
                },
                Value::Training {
                    name: now_name,
                    minutes: now_minutes,
                    kcal: now_kcal,
                },
            ) => name == now_name && close(*minutes, *now_minutes) && close(*kcal, *now_kcal),
            _ => false,
        }
    }

    /// Whether it can be shown, stored and sent exactly as it is.
    pub fn is_valid(&self) -> bool {
        let valid_value = match &self.value {
            Value::Weight { kg } => WEIGHT_KG.contains(kg),
            Value::Training {
                name,
                minutes,
                kcal,
            } => {
                !name.is_empty()
                    && name.chars().count() <= quick::MAX_NAME_CHARS
                    && *name == quick::clean_name(name)
                    && MINUTES.contains(minutes)
                    && KCAL.contains(kcal)
            }
        };
        valid_value
            && !self.id.is_nil()
            && self.at.subsec_nanosecond() == 0
            && (1..=9999).contains(&self.at.year())
    }
}

/// One date's rows of one [`Kind`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Measurements {
    /// Values are exactly as listed, so a row of others may be invalid to write.
    pub rows: Vec<Measurement>,
    /// IDs with another type than the one written by [`crate::Diary::record`].
    /// Regular trainings are among the `rows` too.
    pub other_ids: Vec<Uuid>,
    /// Each unreadable row's ID, or None if the row could belong to any request.
    pub unreadable: Vec<Option<Uuid>>,
}

impl Measurements {
    /// Fails if an own row is listed without being readable as what was written. Such a row must
    /// never count as absent, unchanged or removable. Unreadable rows of others are fine.
    pub fn verify(&self, own: Uuid) -> Result<(), DiaryError> {
        if self.other_ids.contains(&own)
            || self
                .unreadable
                .iter()
                .any(|id| id.is_none_or(|id| id == own))
            || self.rows.iter().filter(|row| row.id == own).count() > 1
        {
            return Err(DiaryError::InvalidResponse);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TrackError {
    #[error("give exactly one of weight, training and water")]
    Kind,
    #[error("add 1 to 5000 whole millilitres of water")]
    Water,
    #[error("the daily water total would overflow")]
    Overflow,
    #[error("the date must not be in the future")]
    Future,
    #[error("weight must be 20 to 500 kg")]
    Weight,
    #[error(
        "a training needs a printable name of 1 to 80 characters, 1 to 1440 minutes and 0 to 10000 kcal"
    )]
    Training,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WeightInput {
    #[schemars(range(min = 20, max = 500))]
    pub kg: f64,
}

/// Ask for unknown kcal.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrainingInput {
    #[schemars(length(min = 1, max = 80))]
    pub name: String,
    #[schemars(range(min = 1, max = 1440))]
    pub minutes: f64,
    #[schemars(range(min = 0, max = 10000))]
    pub kcal: f64,
}

/// Jiff also accepts dates with a time suffix. A caller cannot choose the time of a measurement.
pub fn date<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Date>, D::Error> {
    let Some(text) = Option::<String>::deserialize(deserializer)? else {
        return Ok(None);
    };
    text.parse::<Date>()
        .ok()
        .filter(|date| date.year() > 0 && date.to_string() == text)
        .map(Some)
        .ok_or_else(|| serde::de::Error::custom("expected a date in YYYY-MM-DD format"))
}

/// For optional fields that must be an object if they are given. Null and arrays are refused.
pub fn given<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    preview::object(deserializer).map(Some)
}

/// The value exactly as it would be sent. The same request always leads to the same value.
pub fn value(
    weight: Option<WeightInput>,
    training: Option<TrainingInput>,
) -> Result<Value, TrackError> {
    match (weight, training) {
        (Some(WeightInput { kg }), None) if WEIGHT_KG.contains(&kg) => Ok(Value::Weight { kg }),
        (Some(_), None) => Err(TrackError::Weight),
        (None, Some(training)) => {
            let name = quick::clean_name(&training.name);
            // The length counts as requested, because characters may be lost by cleaning.
            let valid = !name.is_empty()
                && training.name.chars().count() <= quick::MAX_NAME_CHARS
                && MINUTES.contains(&training.minutes)
                && KCAL.contains(&training.kcal);
            valid.then_some(()).ok_or(TrackError::Training)?;
            Ok(Value::Training {
                name,
                minutes: training.minutes,
                // Turns a negative zero into a plain one.
                kcal: training.kcal + 0.0,
            })
        }
        _ => Err(TrackError::Kind),
    }
}

/// When a new measurement was taken: now if it is from today, otherwise at noon. `now` is the
/// user's local time.
pub fn time(now: DateTime, date: Option<Date>) -> Result<DateTime, TrackError> {
    match date {
        Some(date) if date > now.date() => Err(TrackError::Future),
        Some(date) if date < now.date() => Ok(date.at(12, 0, 0, 0)),
        _ => Ok(now.date().at(now.hour(), now.minute(), now.second(), 0)),
    }
}

fn line(value: &Value) -> String {
    match value {
        Value::Weight { kg } => format!("{kg} kg"),
        Value::Training {
            name,
            minutes,
            kcal,
        } => {
            let plural = if *minutes == 1.0 { "" } else { "s" };
            let label = preview::label(name);
            let label = match label.trim() {
                "" => "unnamed",
                label => label,
            };
            format!("{minutes} minute{plural} · {kcal} kcal — {label}")
        }
    }
}

/// Fails if the form could not show the measurement exactly as it is.
pub fn describe(measurement: &Measurement) -> Result<String, DiaryError> {
    if !measurement.is_valid() {
        return Err(DiaryError::InvalidResponse);
    }
    let at = measurement.at;
    let line = line(&measurement.value);
    Ok(format!("{} {}\n• {line}", at.date(), at.time()))
}

/// All existing measurements of the same kind for this date must be readable before adding.
pub fn describe_addition(
    measurement: &Measurement,
    existing: &Measurements,
) -> Result<String, DiaryError> {
    if !existing.unreadable.is_empty() {
        return Err(DiaryError::InvalidResponse);
    }
    let mut message = describe(measurement)?;
    if !existing.rows.is_empty() {
        message.push_str("\nAlready recorded on this date:");
    }
    for row in &existing.rows {
        message.push_str(&format!("\n• {} · {}", row.at.time(), line(&row.value)));
    }
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: i8, hour: i8, minute: i8, second: i8) -> DateTime {
        Date::new(2026, 1, day).unwrap().at(hour, minute, second, 0)
    }

    fn measurement(value: Value) -> Measurement {
        Measurement {
            id: Uuid::from_u128(1),
            at: at(14, 12, 0, 0),
            value,
        }
    }

    fn training(name: &str, minutes: f64, kcal: f64) -> Value {
        Value::Training {
            name: name.into(),
            minutes,
            kcal,
        }
    }

    fn asked(name: &str, minutes: f64, kcal: f64) -> Result<Value, TrackError> {
        let name = name.into();
        value(
            None,
            Some(TrainingInput {
                name,
                minutes,
                kcal,
            }),
        )
    }

    #[test]
    fn values_have_inclusive_limits() {
        let weight = |kg| value(Some(WeightInput { kg }), None);
        for kg in [20.0, 80.125, 500.0] {
            assert_eq!(weight(kg), Ok(Value::Weight { kg }));
        }
        for kg in [19.99, 500.01, 0.0, -80.0, f64::NAN, f64::INFINITY] {
            assert_eq!(weight(kg), Err(TrackError::Weight), "{kg}");
            assert!(!measurement(Value::Weight { kg }).is_valid());
        }

        let long = "ä".repeat(80);
        for (name, minutes, kcal) in [("A", 1.0, 0.0), (long.as_str(), 1440.0, 10_000.0)] {
            let value = asked(name, minutes, kcal).unwrap();
            assert_eq!(value, training(name, minutes, kcal));
            assert!(measurement(value).is_valid());
        }
        for (minutes, kcal) in [
            (0.99, 1.0),
            (1440.01, 1.0),
            (f64::NAN, 1.0),
            (1.0, -0.01),
            (1.0, 10_000.01),
            (1.0, f64::INFINITY),
        ] {
            assert_eq!(asked("Row", minutes, kcal), Err(TrackError::Training));
            assert!(!measurement(training("Row", minutes, kcal)).is_valid());
        }
        assert_eq!(value(None, None), Err(TrackError::Kind));
        let both = TrainingInput {
            name: "Row".into(),
            minutes: 1.0,
            kcal: 1.0,
        };
        let both = value(Some(WeightInput { kg: 80.0 }), Some(both));
        assert_eq!(both, Err(TrackError::Kind));
    }

    #[test]
    fn names_are_cleaned_once_and_never_cut_off() {
        let value = asked(" Row\r\ning\u{202e}\u{7} <b> ", 30.0, -0.0).unwrap();
        assert_eq!(value, training("Rowing b", 30.0, 0.0));
        let shown = describe(&measurement(value)).unwrap();
        assert_eq!(
            shown,
            "2026-01-14 12:00:00\n• 30 minutes · 0 kcal — Rowing b"
        );
        let padded = format!("a{}", "\n".repeat(80));
        for name in ["", " ", "\n\u{202e}", "🏃", padded.as_str()] {
            assert_eq!(asked(name, 30.0, 1.0), Err(TrackError::Training));
        }
        // Whatever would be shown differently is refused.
        for name in ["", " Row", "Row\n", "\u{202e}Row", &"a".repeat(81)] {
            let bad = measurement(training(name, 30.0, 1.0));
            assert!(!bad.is_valid(), "{name:?}");
            assert_eq!(describe(&bad), Err(DiaryError::InvalidResponse));
        }
    }

    #[test]
    fn today_is_now_other_days_are_noon_and_the_future_is_refused() {
        let now = Date::new(2026, 1, 14).unwrap().at(23, 59, 58, 999_999_999);
        let day = |day| Some(Date::new(2026, 1, day).unwrap());
        assert_eq!(time(now, None), Ok(at(14, 23, 59, 58)));
        assert_eq!(time(now, day(14)), Ok(at(14, 23, 59, 58)));
        assert_eq!(time(now, day(13)), Ok(at(13, 12, 0, 0)));
        assert_eq!(time(now, day(15)), Err(TrackError::Future));
        let mut precise = measurement(Value::Weight { kg: 80.0 });
        assert!(precise.is_valid());
        precise.at = now;
        assert!(!precise.is_valid());
    }

    #[test]
    fn forms_list_existing_rows_and_refuse_incomplete_lists() {
        let new = measurement(Value::Weight { kg: 80.125 });
        let plain = "2026-01-14 12:00:00\n• 80.125 kg";
        let nothing = Measurements::default();
        assert_eq!(describe_addition(&new, &nothing).unwrap(), plain);

        let mut early = measurement(Value::Weight { kg: 79.5 });
        early.at = at(14, 7, 5, 9);
        let mut listed = Measurements {
            rows: vec![early, new.clone()],
            other_ids: vec![Uuid::from_u128(2)],
            unreadable: vec![None],
        };
        assert_eq!(
            describe_addition(&new, &listed),
            Err(DiaryError::InvalidResponse)
        );
        listed.unreadable.clear();
        let notice = "\nAlready recorded on this date:\n• 07:05:09 · 79.5 kg\n\
            • 12:00:00 · 80.125 kg";
        let expected = format!("{plain}{notice}");
        assert_eq!(describe_addition(&new, &listed).unwrap(), expected);

        // Names of others are untrusted, and may be missing.
        listed.rows = vec![
            measurement(training("Run\n\u{202e}<b>", 1.0, 2.5)),
            measurement(training("🏃", 2.0, 0.0)),
        ];
        let new = measurement(training("Row", 30.0, 200.0));
        let expected = "2026-01-14 12:00:00\n• 30 minutes · 200 kcal — Row\n\
            Already recorded on this date:\n• 12:00:00 · 1 minute · 2.5 kcal — Runb\n\
            • 12:00:00 · 2 minutes · 0 kcal — unnamed";
        assert_eq!(describe_addition(&new, &listed).unwrap(), expected);
    }

    #[test]
    fn own_rows_of_unknown_content_are_never_absent() {
        let listed = Measurements {
            other_ids: vec![Uuid::from_u128(2)],
            ..Measurements::default()
        };
        assert_eq!(listed.verify(Uuid::from_u128(1)), Ok(()));
        let hidden = listed.verify(Uuid::from_u128(2));
        assert_eq!(hidden, Err(DiaryError::InvalidResponse));
        let row = measurement(Value::Weight { kg: 80.0 });
        let duplicate = Measurements {
            rows: vec![row.clone(), row.clone()],
            ..Measurements::default()
        };
        assert_eq!(duplicate.verify(row.id), Err(DiaryError::InvalidResponse));
    }
}
