//! Crash-safe record of diary writes, so that no confirmed request is ever sent twice.
//!
//! Every write is reserved in SQLite *before* the diary is contacted. Whoever wins the reservation
//! is the only one to ever call [`Diary::add`] for that request. All later calls only read the
//! diary to find out what happened. No database lock or transaction is held across an `.await`.
use std::{
    collections::{BTreeSet, HashSet},
    fs::OpenOptions,
    path::Path,
    sync::Mutex,
    time::Duration,
};

use butler_core::{Diary, DiaryError, Entry, Item, Meal, quick};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// What is known about a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// All entries have been observed in the diary.
    Applied,
    /// Some, but not all, entries were seen in the diary. The rest is not resent.
    Partial,
    /// The outcome is unknown and no entry was seen yet. Nothing is resent.
    Unconfirmed,
    /// The diary refused the request and no entry was seen.
    Rejected,
    /// None of the request's entries remain on their dates.
    Undone,
    /// An undo was started, but entries remain or the original write may still arrive.
    UndoUnconfirmed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct Receipt {
    pub request_id: Uuid,
    pub status: Status,
}

/// Messages never contain paths, SQL, IDs or diary content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum JournalError {
    #[error("the local journal is unavailable; the outcome may be unknown")]
    Storage,
    #[error("the request needs distinct entries with valid amounts and names")]
    InvalidRequest,
    #[error("the request or entry ID was already used for different entries")]
    Conflict,
    #[error("the request is not in the journal")]
    UnknownRequest,
    #[error("an entry was changed after it was written; nothing was removed")]
    EntryChanged,
    #[error(transparent)]
    Diary(#[from] DiaryError),
}

impl From<rusqlite::Error> for JournalError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}

/// Name of an account's journal file: the lowercase SHA-256 of its normalized username.
/// Changing it would orphan existing journals, and with them retry protection and undo.
pub fn file_name(username: &str) -> String {
    let hash: String = Sha256::digest(username.trim().to_lowercase())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{hash}.sqlite3")
}

const SCHEMA_VERSION: i64 = 2;
/// Unchanged since version 1.
/// `settled`: the write was definitively refused.
/// `undo`: 0 = not requested, 1 = started, 2 = finished.
const REQUESTS: &str = "
    CREATE TABLE requests (
        id TEXT PRIMARY KEY,
        settled INTEGER NOT NULL DEFAULT 0,
        undo INTEGER NOT NULL DEFAULT 0
    ) STRICT;";
/// `food_id` and `quantity`: product and base units, or recipe and portions.
/// `name` to `fat_g`: quick entries only, with the name as sent. A macro that was not sent is null.
/// `seen`: the diary listed the entry at least once.
const ENTRIES: &str = "
    CREATE TABLE entries (
        id TEXT PRIMARY KEY,
        request_id TEXT NOT NULL REFERENCES requests(id),
        position INTEGER NOT NULL,
        kind TEXT NOT NULL,
        food_id TEXT,
        quantity REAL,
        name TEXT,
        kcal REAL,
        protein_g REAL,
        carbs_g REAL,
        fat_g REAL,
        meal TEXT NOT NULL,
        date TEXT NOT NULL,
        seen INTEGER NOT NULL DEFAULT 0,
        UNIQUE (request_id, position),
        CHECK (CASE
            WHEN kind IN ('product', 'recipe') THEN
                food_id IS NOT NULL AND quantity IS NOT NULL
                AND coalesce(name, kcal, protein_g, carbs_g, fat_g) IS NULL
            WHEN kind = 'quick' THEN
                name IS NOT NULL AND kcal IS NOT NULL AND coalesce(food_id, quantity) IS NULL
            ELSE 0
        END)
    ) STRICT;";
/// Version 1 knew products only.
const COPY_VERSION_1: &str = "
    INSERT INTO entries (id, request_id, position, kind, food_id, quantity, meal, date, seen)
        SELECT id, request_id, position, 'product', product_id, amount, meal, date, seen
        FROM entries_v1;
    DROP TABLE entries_v1;";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Undo {
    No = 0,
    Started = 1,
    Finished = 2,
}

/// Snapshot of one journaled request.
struct Record {
    id: Uuid,
    settled: bool,
    undo: Undo,
    entries: Vec<Entry>,
    seen: HashSet<Uuid>,
}

impl Record {
    fn all_seen(&self) -> bool {
        self.seen.len() == self.entries.len()
    }

    fn receipt(&self) -> Receipt {
        let status = match self.undo {
            Undo::Finished => Status::Undone,
            Undo::Started => Status::UndoUnconfirmed,
            Undo::No if self.all_seen() => Status::Applied,
            Undo::No if !self.seen.is_empty() => Status::Partial,
            Undo::No if self.settled => Status::Rejected,
            Undo::No => Status::Unconfirmed,
        };
        Receipt {
            request_id: self.id,
            status,
        }
    }
}

pub struct Journal {
    db: Mutex<Connection>,
}

impl Journal {
    /// Opens, upgrades or creates the journal. The parent directory must exist. If an upgrade
    /// fails, the file keeps its previous version.
    pub fn open(path: &Path) -> Result<Self, JournalError> {
        // SQLite gives its temporary rollback file the same permissions as the database.
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(path).map_err(|_| JournalError::Storage)?;
        Self::init(Connection::open(path)?)
    }

    pub fn memory() -> Result<Self, JournalError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut db: Connection) -> Result<Self, JournalError> {
        db.busy_timeout(Duration::from_secs(5))?;
        // A reservation must survive power loss before the diary is contacted.
        db.execute_batch("PRAGMA synchronous = EXTRA; PRAGMA foreign_keys = ON;")?;
        // The version is read under the write lock, so only one process ever upgrades the file.
        // Returning early rolls everything back.
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version = tx.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?;
        match version {
            0 => {
                tx.execute_batch(REQUESTS)?;
                tx.execute_batch(ENTRIES)?;
            }
            1 => {
                tx.execute_batch("ALTER TABLE entries RENAME TO entries_v1")?;
                tx.execute_batch(ENTRIES)?;
                tx.execute_batch(COPY_VERSION_1)?;
            }
            SCHEMA_VERSION => {}
            _ => return Err(JournalError::Storage),
        }
        if version != SCHEMA_VERSION {
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        tx.commit()?;
        Ok(Self { db: Mutex::new(db) })
    }

    /// Writes the entries at most once per `request_id`, across restarts and processes.
    ///
    /// A replay never writes. It compares the entries without their IDs and order, then reads the
    /// diary if the outcome is still open. `Ok` does not imply success: check [`Receipt::status`].
    pub async fn submit(
        &self,
        diary: &dyn Diary,
        request_id: Uuid,
        entries: &[Entry],
    ) -> Result<Receipt, JournalError> {
        let ids: HashSet<_> = entries.iter().map(|e| e.id).collect();
        let valid_items = entries.iter().all(|e| match e.item {
            Item::Product {
                amount: quantity, ..
            }
            | Item::Recipe {
                portions: quantity, ..
            } => quantity.is_finite() && quantity > 0.0,
            Item::Quick { .. } => quick::is_valid(&e.item),
        });
        if entries.is_empty() || ids.len() != entries.len() || !valid_items {
            return Err(JournalError::InvalidRequest);
        }

        if self.reserve(request_id, entries)? {
            let result = diary.add(entries).await;
            // A 2xx reply may still describe a partial batch. Verify IDs and values.
            if matches!(
                result,
                Err(DiaryError::Authentication
                    | DiaryError::NotFound
                    | DiaryError::RecipeNotFound
                    | DiaryError::Rejected
                    | DiaryError::RejectedStatus(_))
            ) {
                self.record_outcome(request_id, true, &HashSet::new())?;
            }
        }
        self.reconcile(diary, request_id).await
    }

    pub async fn reconcile(
        &self,
        diary: &dyn Diary,
        request_id: Uuid,
    ) -> Result<Receipt, JournalError> {
        let record = self.load(request_id)?;
        if record.all_seen() || record.undo != Undo::No {
            return Ok(record.receipt());
        }
        match read(diary, &record.entries).await {
            Ok(found) => Ok(self
                .record_outcome(request_id, false, &ids_of(&found))?
                .receipt()),
            Err(JournalError::EntryChanged) => Err(JournalError::EntryChanged),
            Err(_) if record.seen.is_empty() => Ok(Receipt {
                request_id,
                status: Status::Unconfirmed,
            }),
            Err(_) => Ok(record.receipt()),
        }
    }

    /// The entries as originally written, whatever happened to them since. Reads only the journal.
    pub fn undo_entries(&self, request_id: Uuid) -> Result<Vec<Entry>, JournalError> {
        Ok(self.load(request_id)?.entries)
    }

    /// Removes the request's entries that are still in the diary.
    ///
    /// If any of them was changed, nothing is removed. Repeating an unfinished undo is safe: only
    /// entries just read back unchanged are removed, and their random IDs are never written again.
    pub async fn undo(&self, diary: &dyn Diary, request_id: Uuid) -> Result<Receipt, JournalError> {
        // Whether the write is over must be known before reading. Otherwise an entry arriving
        // between the read and the write's acknowledgement would be missed.
        let before = self.load(request_id)?;
        if before.undo == Undo::Finished {
            return Ok(before.receipt());
        }
        let found = read(diary, &before.entries).await?;
        let record = self.record_outcome(request_id, false, &ids_of(&found))?;
        if record.undo == Undo::No && record.seen.is_empty() {
            return Ok(record.receipt());
        }

        // A missing entry may have moved to another date in the app.
        if found.is_empty() && before.undo == Undo::No {
            return Ok(Receipt {
                request_id,
                status: Status::UndoUnconfirmed,
            });
        }
        self.advance_undo(request_id, Undo::Started)?;
        if !found.is_empty() {
            let ids: Vec<_> = found.iter().map(|e| e.id).collect();
            let _outcome = diary.remove(&ids).await;
            let gone = read(diary, &before.entries)
                .await
                .is_ok_and(|left| left.is_empty());
            if !gone {
                return Ok(self.load(request_id)?.receipt());
            }
        }
        let arrived = before.seen.union(&ids_of(&found)).count() == before.entries.len();
        if before.settled || arrived {
            self.advance_undo(request_id, Undo::Finished)?;
        }
        Ok(self.load(request_id)?.receipt())
    }
}

impl Journal {
    fn transact<T>(
        &self,
        work: impl FnOnce(&Transaction) -> Result<T, JournalError>,
    ) -> Result<T, JournalError> {
        let mut db = self.db.lock().map_err(|_| JournalError::Storage)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = work(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    /// Returns whether the caller won the right to write. `false` means an equal request exists.
    fn reserve(&self, request_id: Uuid, entries: &[Entry]) -> Result<bool, JournalError> {
        self.transact(|tx| {
            if let Some(known) = find(tx, request_id)? {
                return if same_content(&known.entries, entries) {
                    Ok(false)
                } else {
                    Err(JournalError::Conflict)
                };
            }
            tx.execute(
                "INSERT INTO requests (id) VALUES (?1)",
                [request_id.to_string()],
            )?;
            let mut insert = tx.prepare(
                "INSERT INTO entries (id, request_id, position, kind, food_id, quantity,
                                      name, kcal, protein_g, carbs_g, fat_g, meal, date)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT (id) DO NOTHING",
            )?;
            for (position, entry) in (0_i64..).zip(entries) {
                let item = Columns::from(&entry.item);
                let inserted = insert.execute(params![
                    entry.id.to_string(),
                    request_id.to_string(),
                    position,
                    item.kind,
                    item.food_id,
                    item.quantity,
                    item.name,
                    item.kcal,
                    item.protein_g,
                    item.carbs_g,
                    item.fat_g,
                    meal_name(entry.meal),
                    entry.date.to_string(),
                ])?;
                if inserted == 0 {
                    return Err(JournalError::Conflict);
                }
            }
            Ok(true)
        })
    }

    fn load(&self, request_id: Uuid) -> Result<Record, JournalError> {
        self.transact(|tx| find(tx, request_id)?.ok_or(JournalError::UnknownRequest))
    }

    /// Only ever adds knowledge, so concurrent callers cannot overwrite each other's findings.
    fn record_outcome(
        &self,
        request_id: Uuid,
        settled: bool,
        seen: &HashSet<Uuid>,
    ) -> Result<Record, JournalError> {
        self.transact(|tx| {
            tx.execute(
                "UPDATE requests SET settled = max(settled, ?2) WHERE id = ?1",
                params![request_id.to_string(), settled],
            )?;
            let mut mark =
                tx.prepare("UPDATE entries SET seen = 1 WHERE id = ?1 AND request_id = ?2")?;
            for id in seen {
                mark.execute([id.to_string(), request_id.to_string()])?;
            }
            find(tx, request_id)?.ok_or(JournalError::UnknownRequest)
        })
    }

    fn advance_undo(&self, request_id: Uuid, undo: Undo) -> Result<(), JournalError> {
        self.transact(|tx| {
            tx.execute(
                "UPDATE requests SET undo = max(undo, ?2) WHERE id = ?1",
                params![request_id.to_string(), undo as i64],
            )?;
            Ok(())
        })
    }
}

fn find(tx: &Transaction, request_id: Uuid) -> Result<Option<Record>, JournalError> {
    let id = request_id.to_string();
    let header = tx
        .query_row(
            "SELECT settled, undo FROM requests WHERE id = ?1",
            [&id],
            |row| Ok((row.get::<_, bool>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()?;
    let Some((settled, undo)) = header else {
        return Ok(None);
    };
    let undo = match undo {
        0 => Undo::No,
        1 => Undo::Started,
        2 => Undo::Finished,
        _ => return Err(JournalError::Storage),
    };
    let mut record = Record {
        id: request_id,
        settled,
        undo,
        entries: Vec::new(),
        seen: HashSet::new(),
    };
    let mut query = tx.prepare(
        "SELECT id, meal, date, seen, kind, food_id, quantity,
                name, kcal, protein_g, carbs_g, fat_g
         FROM entries WHERE request_id = ?1 ORDER BY position",
    )?;
    let mut rows = query.query([&id])?;
    while let Some(row) = rows.next()? {
        let entry = Entry {
            id: parse(row.get(0)?)?,
            item: match row.get::<_, String>(4)?.as_str() {
                "product" => Item::Product {
                    product_id: parse(row.get(5)?)?,
                    amount: row.get(6)?,
                },
                "recipe" => Item::Recipe {
                    recipe_id: parse(row.get(5)?)?,
                    portions: row.get(6)?,
                },
                "quick" => Item::Quick {
                    name: row.get(7)?,
                    kcal: row.get(8)?,
                    protein_g: row.get(9)?,
                    carbs_g: row.get(10)?,
                    fat_g: row.get(11)?,
                },
                _ => return Err(JournalError::Storage),
            },
            meal: parse_meal(&row.get::<_, String>(1)?)?,
            date: parse(row.get(2)?)?,
        };
        if row.get(3)? {
            record.seen.insert(entry.id);
        }
        record.entries.push(entry);
    }
    Ok(Some(record))
}

fn parse<T: std::str::FromStr>(text: String) -> Result<T, JournalError> {
    text.parse().map_err(|_| JournalError::Storage)
}

fn meal_name(meal: Meal) -> &'static str {
    match meal {
        Meal::Breakfast => "breakfast",
        Meal::Lunch => "lunch",
        Meal::Dinner => "dinner",
        Meal::Snack => "snack",
    }
}

fn parse_meal(name: &str) -> Result<Meal, JournalError> {
    [Meal::Breakfast, Meal::Lunch, Meal::Dinner, Meal::Snack]
        .into_iter()
        .find(|meal| meal_name(*meal) == name)
        .ok_or(JournalError::Storage)
}

/// An item as stored in the entries table.
#[derive(Default)]
struct Columns<'a> {
    kind: &'static str,
    food_id: Option<String>,
    quantity: Option<f64>,
    name: Option<&'a str>,
    kcal: Option<f64>,
    protein_g: Option<f64>,
    carbs_g: Option<f64>,
    fat_g: Option<f64>,
}

impl<'a> From<&'a Item> for Columns<'a> {
    fn from(item: &'a Item) -> Self {
        match item {
            Item::Product { product_id, amount } => Self {
                kind: "product",
                food_id: Some(product_id.to_string()),
                quantity: Some(*amount),
                ..Self::default()
            },
            Item::Recipe {
                recipe_id,
                portions,
            } => Self {
                kind: "recipe",
                food_id: Some(recipe_id.to_string()),
                quantity: Some(*portions),
                ..Self::default()
            },
            Item::Quick {
                name,
                kcal,
                protein_g,
                carbs_g,
                fat_g,
            } => Self {
                kind: "quick",
                name: Some(name),
                kcal: Some(*kcal),
                protein_g: *protein_g,
                carbs_g: *carbs_g,
                fat_g: *fat_g,
                ..Self::default()
            },
        }
    }
}

/// Compares entries without their IDs and order.
fn same_content(known: &[Entry], asked: &[Entry]) -> bool {
    let mut rest: Vec<_> = known.iter().collect();
    let all_known = asked.iter().all(|e| {
        let twin = rest
            .iter()
            .position(|k| (&k.item, k.meal, k.date) == (&e.item, e.meal, e.date));
        twin.map(|i| rest.swap_remove(i)).is_some()
    });
    all_known && rest.is_empty()
}

/// Reads which of `own` entries are in the diary right now, matched by ID. Fails if any of them
/// could be there without being readable, or was changed. So whatever is returned can be recorded
/// as seen and removed.
async fn read(diary: &dyn Diary, own: &[Entry]) -> Result<Vec<Entry>, JournalError> {
    let ids = ids_of(own);
    let dates: BTreeSet<_> = own.iter().map(|e| e.date).collect();
    let mut found = Vec::new();
    let mut changed = false;
    for date in dates {
        let listed = diary.entries(date).await?;
        listed.verify(own.iter().filter(|e| e.date == date))?;
        for now in listed.rows.into_iter().filter(|e| ids.contains(&e.id)) {
            changed |=
                listed.retimed_ids.contains(&now.id) || !own.iter().any(|own| unchanged(own, &now));
            found.push(now);
        }
    }
    if changed {
        return Err(JournalError::EntryChanged);
    }
    Ok(found)
}

fn unchanged(own: &Entry, now: &Entry) -> bool {
    // Quantities may lose their last digits in the diary's number format.
    let close = |own: f64, now: f64| (own - now).abs() <= own * 1e-9;
    let same_item = match (&own.item, &now.item) {
        (
            Item::Product { product_id, amount },
            Item::Product {
                product_id: id,
                amount: now,
            },
        ) => product_id == id && close(*amount, *now),
        (
            Item::Recipe {
                recipe_id,
                portions,
            },
            Item::Recipe {
                recipe_id: id,
                portions: now,
            },
        ) => recipe_id == id && close(*portions, *now),
        (
            Item::Quick {
                name,
                kcal,
                protein_g,
                carbs_g,
                fat_g,
            },
            Item::Quick {
                name: now_name,
                kcal: now_kcal,
                protein_g: now_protein,
                carbs_g: now_carbs,
                fat_g: now_fat,
            },
        ) => {
            // The diary may add macros that were not sent.
            let kept = |own: &Option<f64>, now: &Option<f64>| {
                own.is_none_or(|own| now.is_some_and(|now| close(own, now)))
            };
            name == now_name
                && close(*kcal, *now_kcal)
                && kept(protein_g, now_protein)
                && kept(carbs_g, now_carbs)
                && kept(fat_g, now_fat)
        }
        _ => false,
    };
    same_item && (own.id, own.meal, own.date) == (now.id, now.meal, now.date)
}

fn ids_of(entries: &[Entry]) -> HashSet<Uuid> {
    entries.iter().map(|e| e.id).collect()
}

#[cfg(test)]
mod tests;
