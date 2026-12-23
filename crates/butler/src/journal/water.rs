//! An ID-free total cannot prove ownership. Only a returned write can enter the pending
//! state, so a replay racing a definitive rejection can never turn it into an applied write.
use super::*;
use butler_core::water::Change;
use std::{fs::File, path::PathBuf};

#[derive(Default)]
pub(super) struct Lock {
    pub(super) path: Option<PathBuf>,
    local: tokio::sync::Mutex<()>,
}

impl Lock {
    /// The empty companion file stays in place. Closing the handle releases the OS lock
    /// even on cancellation or process death. No lock is held while a form is open.
    fn acquire(&self) -> Result<(tokio::sync::MutexGuard<'_, ()>, Option<File>), JournalError> {
        let local = self.local.try_lock().map_err(|_| JournalError::WaterBusy)?;
        let Some(path) = &self.path else {
            return Ok((local, None));
        };
        let file = private_file(path)?;
        file.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => JournalError::WaterBusy,
            std::fs::TryLockError::Error(_) => JournalError::Storage,
        })?;
        Ok((local, Some(file)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Reserved = 0,
    Observed = 1,
    Pending = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaterRecord {
    pub change: Change,
    state: State,
}

impl WaterRecord {
    pub(super) fn load(row: &rusqlite::Row<'_>) -> Result<Self, JournalError> {
        // The v3 columns are REAL. All u32 values are exactly representable.
        let ml = |value: f64| {
            let whole = value as u32;
            (f64::from(whole) == value)
                .then_some(whole)
                .ok_or(JournalError::Storage)
        };
        let change = Change {
            at: parse(row.get(2)?)?,
            before_ml: ml(row.get(8)?)?,
            after_ml: ml(row.get(9)?)?,
        };
        if !change.is_addition() {
            return Err(JournalError::Storage);
        }
        let state = match row.get::<_, i64>(3)? {
            0 => State::Reserved,
            1 => State::Observed,
            2 => State::Pending,
            _ => return Err(JournalError::Storage),
        };
        Ok(Self { change, state })
    }

    pub(super) fn observed(&self) -> bool {
        self.state == State::Observed
    }
}

impl Journal {
    pub async fn submit_water(
        &self,
        diary: &dyn Diary,
        id: Uuid,
        change: Change,
    ) -> Result<Receipt, JournalError> {
        if !change.is_addition() {
            return Err(JournalError::InvalidRequest);
        }
        let _guard = self.water_lock.acquire()?;
        match self.operation(id) {
            Ok(Operation::Water(own))
                if own
                    .change
                    .matches(Some(change.at.date()), change.after_ml - change.before_ml) =>
            {
                return self.reconcile(diary, id).await;
            }
            Ok(_) => return Err(JournalError::Conflict),
            Err(JournalError::UnknownRequest) => {}
            Err(error) => return Err(error),
        }
        Self::check_water(diary, change).await?;
        self.reserve_water(id, change)?;
        let result = diary.set_water(change.at, change.after_ml).await;
        if refused(result) {
            // No read can prove ownership after a refusal. A third total or failed read
            // leaves the reservation permanently unconfirmed and ineligible for undo.
            let current = diary.water(change.at.date()).await;
            if current == Ok(change.before_ml) || current == Ok(change.after_ml) {
                return Ok(self.record_outcome(id, true, &HashSet::new())?.receipt());
            }
            return Ok(self.load(id)?.receipt());
        }
        self.transact(|tx| {
            tx.execute(
                "UPDATE measurements SET seen = 2 WHERE request_id = ?1",
                [id.to_string()],
            )?;
            Ok(())
        })?;
        self.reconcile(diary, id).await
    }

    pub async fn check_water(diary: &dyn Diary, change: Change) -> Result<(), JournalError> {
        if diary.water(change.at.date()).await? != change.before_ml {
            return Err(JournalError::WaterChanged);
        }
        Ok(())
    }

    pub(super) fn reserve_water(&self, id: Uuid, change: Change) -> Result<(), JournalError> {
        self.transact(|tx| {
            if find(tx, id)?.is_some() {
                return Err(JournalError::Conflict);
            }
            tx.execute("INSERT INTO requests (id) VALUES (?1)", [id.to_string()])?;
            // A later matching observation might belong to this new change instead.
            expire_pending(tx, change)?;
            tx.execute(
                "INSERT INTO measurements (request_id,kind,at,before_ml,after_ml)
                VALUES (?1,'water',?2,?3,?4)",
                params![
                    id.to_string(),
                    format!("{} {}", change.at.date(), change.at.time()),
                    change.before_ml,
                    change.after_ml
                ],
            )?;
            Ok(())
        })
    }

    pub(super) async fn reconcile_water(
        &self,
        diary: &dyn Diary,
        record: &Record,
        water: &WaterRecord,
    ) -> Result<Receipt, JournalError> {
        if record.settled || water.state != State::Pending {
            return Ok(record.receipt());
        }
        if diary.water(water.change.at.date()).await == Ok(water.change.after_ml) {
            self.transact(|tx| {
                tx.execute(
                    "UPDATE measurements SET seen = 1 WHERE request_id = ?1 AND seen = 2",
                    [record.id.to_string()],
                )?;
                Ok(())
            })?;
        }
        Ok(self.load(record.id)?.receipt())
    }

    pub async fn undo_water(
        &self,
        diary: &dyn Diary,
        id: Uuid,
        restore: Change,
    ) -> Result<Receipt, JournalError> {
        let _guard = self.water_lock.acquire()?;
        let record = self.load(id)?;
        let Operation::Water(own) = &record.operation else {
            return Err(JournalError::Conflict);
        };
        if own.change.restore(restore.at) != Ok(restore) {
            return Err(JournalError::Conflict);
        }
        if record.receipt().status != Status::Applied {
            return Ok(record.receipt());
        }
        Self::check_water(diary, restore).await?;
        // Never repeat this POST, even if a later read matches the original value again.
        self.transact(|tx| {
            expire_pending(tx, restore)?;
            let changed = tx.execute(
                "UPDATE requests SET undo = 1 WHERE id = ?1 AND undo = 0 AND settled = 0",
                [id.to_string()],
            )?;
            (changed == 1).then_some(()).ok_or(JournalError::Conflict)
        })?;
        let result = diary.set_water(restore.at, restore.after_ml).await;
        if diary.water(restore.at.date()).await == Ok(restore.after_ml) && !refused(result) {
            self.advance_undo(id, Undo::Finished)?;
        }
        Ok(self.load(id)?.receipt())
    }
}

fn expire_pending(tx: &Transaction, change: Change) -> Result<(), JournalError> {
    tx.execute(
        "UPDATE measurements SET seen = 0 WHERE kind = 'water' AND seen = 2 AND substr(at, 1, 10) = ?1",
        [change.at.date().to_string()],
    )?;
    Ok(())
}
