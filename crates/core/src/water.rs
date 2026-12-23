//! Water is a daily total. A write replaces it, so both totals belong in the preview.
use jiff::civil::{Date, DateTime};

use crate::track::{self, TrackError};

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WaterInput {
    #[schemars(range(min = 1, max = 5000))]
    pub add_ml: u32,
}

impl WaterInput {
    pub fn validate(&self) -> Result<(), TrackError> {
        (1..=5000)
            .contains(&self.add_ml)
            .then_some(())
            .ok_or(TrackError::Water)
    }
}

/// A change in the direction shown in the confirmation form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub at: DateTime,
    pub before_ml: u32,
    pub after_ml: u32,
}

impl Change {
    pub fn add(at: DateTime, before_ml: u32, add_ml: u32) -> Result<Self, TrackError> {
        WaterInput { add_ml }.validate()?;
        let after_ml = before_ml.checked_add(add_ml).ok_or(TrackError::Overflow)?;
        Ok(Self {
            at,
            before_ml,
            after_ml,
        })
    }

    pub fn restore(self, now: DateTime) -> Result<Self, TrackError> {
        Ok(Self {
            at: time(now, Some(self.at.date()))?,
            before_ml: self.after_ml,
            after_ml: self.before_ml,
        })
    }

    pub fn is_addition(self) -> bool {
        (1..=9999).contains(&self.at.year())
            && self.at.subsec_nanosecond() == 0
            && (1..=5000).contains(&self.after_ml.saturating_sub(self.before_ml))
    }

    pub fn matches(self, date: Option<Date>, add_ml: u32) -> bool {
        date.is_none_or(|date| self.at.date() == date)
            && self.after_ml.checked_sub(self.before_ml) == Some(add_ml)
    }

    pub fn describe(self) -> String {
        let delta = i64::from(self.after_ml) - i64::from(self.before_ml);
        format!(
            "{} {}\n• {} ml → {} ml ({delta:+} ml)",
            self.at.date(),
            self.at.time(),
            self.before_ml,
            self.after_ml
        )
    }
}

/// Backdated totals must come last on their date.
pub fn time(now: DateTime, date: Option<Date>) -> Result<DateTime, TrackError> {
    let at = track::time(now, date)?;
    Ok(if at.date() < now.date() {
        at.date().at(23, 59, 59, 0)
    } else {
        at
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_totals_times_and_bounds() {
        let now = Date::new(2026, 1, 14).unwrap().at(7, 8, 9, 123);
        let at = time(now, None).unwrap();
        assert_eq!(at, now.date().at(7, 8, 9, 0));
        let yesterday = now.date().yesterday().unwrap();
        assert_eq!(time(now, Some(yesterday)), Ok(yesterday.at(23, 59, 59, 0)));
        assert_eq!(
            time(now, now.date().tomorrow().ok()),
            Err(TrackError::Future)
        );
        for add in [0, 5001] {
            assert_eq!(Change::add(at, 0, add), Err(TrackError::Water));
        }
        assert_eq!(Change::add(at, u32::MAX, 1), Err(TrackError::Overflow));
        let max = Change::add(at, u32::MAX - 5000, 5000).unwrap();
        assert!(max.is_addition());
        let next = now.date().tomorrow().unwrap().at(1, 2, 3, 0);
        let undo = max.restore(next).unwrap();
        assert_eq!(undo.at, now.date().at(23, 59, 59, 0));
        assert_eq!(undo.before_ml, u32::MAX);
        assert_eq!(undo.after_ml, u32::MAX - 5000);
        assert!(!undo.is_addition());
    }
}
