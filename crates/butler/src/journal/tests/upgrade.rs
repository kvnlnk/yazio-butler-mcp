//! Journals written by version 1. Real processes are covered by the stdio tests.
use rusqlite::types::Value;

use super::*;

/// The exact schema of version 1. Never change it.
const VERSION_1: &str = "
    CREATE TABLE requests (
        id TEXT PRIMARY KEY,
        settled INTEGER NOT NULL DEFAULT 0,
        undo INTEGER NOT NULL DEFAULT 0
    ) STRICT;
    CREATE TABLE entries (
        id TEXT PRIMARY KEY,
        request_id TEXT NOT NULL REFERENCES requests(id),
        position INTEGER NOT NULL,
        product_id TEXT NOT NULL,
        amount REAL NOT NULL,
        meal TEXT NOT NULL,
        date TEXT NOT NULL,
        seen INTEGER NOT NULL DEFAULT 0,
        UNIQUE (request_id, position)
    ) STRICT;
    PRAGMA user_version = 1;";

/// One version 1 request with the entries of [`two`].
struct Old {
    id: Uuid,
    entries: Vec<Entry>,
}

impl Old {
    /// Writes the rows with version 1 statements.
    fn insert(db: &Connection, settled: bool, undo: i64, seen: usize) -> Self {
        let (id, entries) = (Uuid::new_v4(), two());
        db.execute(
            "INSERT INTO requests (id, settled, undo) VALUES (?1, ?2, ?3)",
            params![id.to_string(), settled, undo],
        )
        .unwrap();
        for (position, entry) in entries.iter().enumerate() {
            let Item::Product { product_id, amount } = entry.item else {
                unreachable!()
            };
            db.execute(
                "INSERT INTO entries (id, request_id, position, product_id, amount, meal, date, seen)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'lunch', ?6, ?7)",
                params![
                    entry.id.to_string(),
                    id.to_string(),
                    position as i64,
                    product_id.to_string(),
                    amount,
                    entry.date.to_string(),
                    position < seen,
                ],
            )
            .unwrap();
        }
        Self { id, entries }
    }

    async fn replay(&self, journal: &Journal, diary: &Fake) -> Status {
        let entries = with_new_ids(&self.entries);
        let receipt = journal.submit(diary, self.id, &entries).await;
        receipt.unwrap().status
    }
}

fn version_1(path: &Path) -> Connection {
    let db = Connection::open(path).unwrap();
    db.execute_batch(VERSION_1).unwrap();
    db
}

fn number(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |row| row.get(0)).unwrap()
}

/// Everything in the file: version, schema and rows.
fn dump(db: &Connection) -> Vec<Vec<Value>> {
    let mut rows = vec![vec![Value::Integer(number(db, "PRAGMA user_version"))]];
    for sql in [
        "SELECT type, name, tbl_name, sql FROM sqlite_schema ORDER BY name",
        "SELECT * FROM requests ORDER BY id",
        "SELECT * FROM entries ORDER BY id",
    ] {
        let mut query = db.prepare(sql).unwrap();
        let columns = query.column_count();
        let found = query
            .query_map([], |row| (0..columns).map(|i| row.get(i)).collect())
            .unwrap();
        rows.extend(found.map(Result::unwrap));
    }
    rows
}

#[tokio::test]
async fn version_1_requests_can_still_be_replayed_and_undone() {
    let (_dir, path) = temp();
    let db = version_1(&path);
    let applied = Old::insert(&db, false, 0, 2);
    let open = Old::insert(&db, false, 0, 0);
    let partial = Old::insert(&db, false, 0, 1);
    let rejected = Old::insert(&db, true, 0, 0);
    let undoing = Old::insert(&db, false, 1, 2);
    let undone = Old::insert(&db, false, 2, 2);
    drop(db);

    let diary = Fake::new();
    let visible = [
        &applied.entries[..],
        &partial.entries[..1],
        &undoing.entries[1..],
    ];
    *diary.stored.lock().unwrap() = visible.concat();
    let journal = Journal::open(&path).unwrap();
    for (old, expected) in [
        (&applied, Status::Applied),
        (&open, Status::Unconfirmed),
        (&partial, Status::Partial),
        (&rejected, Status::Rejected),
        (&undoing, Status::UndoUnconfirmed),
        (&undone, Status::Undone),
    ] {
        assert_eq!(journal.undo_entries(old.id).unwrap(), old.entries);
        assert_eq!(old.replay(&journal, &diary).await, expected);
        let other = journal.submit(&diary, old.id, &[entry(1, 9.0, 1)]).await;
        assert_eq!(other, Err(JournalError::Conflict));
    }

    // The open write arrives late and is recognized.
    diary.stored.lock().unwrap().extend(open.entries.clone());
    assert_eq!(open.replay(&journal, &diary).await, Status::Applied);

    for (old, expected, removals) in [
        (&applied, Status::Undone, 1),
        (&open, Status::Undone, 2),
        // The second entry may still arrive.
        (&partial, Status::UndoUnconfirmed, 3),
        (&rejected, Status::Rejected, 3),
        (&undoing, Status::Undone, 4),
        (&undone, Status::Undone, 4),
    ] {
        let undo = journal.undo(&diary, old.id).await.unwrap();
        assert_eq!(undo.status, expected);
        assert_eq!(diary.removed().len(), removals);
    }
    assert!(diary.stored().is_empty());
    assert_eq!(diary.adds(), 0);
}

#[test]
fn an_upgraded_journal_equals_a_new_one_and_stays_as_it_is() {
    let (_dir, path) = temp();
    let db = version_1(&path);
    Old::insert(&db, false, 0, 1);
    drop(Journal::open(&path).unwrap());
    let upgraded = dump(&db);
    assert_eq!(upgraded[0], [Value::Integer(2)]);
    assert_eq!(
        number(&db, "SELECT count(*) FROM pragma_foreign_key_check"),
        0
    );
    drop(Journal::open(&path).unwrap());
    assert_eq!(dump(&db), upgraded);

    let (_dir, path) = temp();
    drop(Journal::open(&path).unwrap());
    let new = dump(&Connection::open(&path).unwrap());
    assert_eq!(upgraded[..new.len()], new);
}

#[test]
fn a_failure_in_the_middle_of_an_upgrade_keeps_version_1() {
    let (_dir, path) = temp();
    let db = version_1(&path);
    Old::insert(&db, false, 0, 2);
    // This entry has no request, so copying fails after the new table was created.
    db.execute_batch(
        "PRAGMA foreign_keys = OFF;
         INSERT INTO entries VALUES ('orphan', 'nobody', 0, 'product', 1.0, 'lunch', '2026-01-01', 0)",
    )
    .unwrap();
    let before = dump(&db);
    for _ in 0..2 {
        assert_eq!(Journal::open(&path).err(), Some(JournalError::Storage));
        assert_eq!(dump(&db), before);
    }
    assert_eq!(before[0], [Value::Integer(1)]);

    // Nothing is left behind that would block a later attempt.
    db.execute("DELETE FROM entries WHERE id = 'orphan'", [])
        .unwrap();
    assert!(Journal::open(&path).is_ok());
    assert_eq!(number(&db, "SELECT count(*) FROM entries"), 2);
}

#[test]
fn newer_or_invalid_versions_are_refused_and_left_alone() {
    for version in [3, 99, -1] {
        let (_dir, path) = temp();
        drop(Journal::open(&path).unwrap());
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
        let before = dump(&db);
        assert_eq!(Journal::open(&path).err(), Some(JournalError::Storage));
        assert_eq!(dump(&db), before);
    }
}

#[test]
fn connections_opening_together_upgrade_once() {
    // SQLite counts schema changes, so a second upgrade would show up in the counter.
    let counters = [1, 8].map(|connections| {
        let (_dir, path) = temp();
        let db = version_1(&path);
        let old = Old::insert(&db, false, 0, 2);
        let start = std::sync::Barrier::new(connections);
        std::thread::scope(|scope| {
            for _ in 0..connections {
                scope.spawn(|| {
                    start.wait();
                    let journal = Journal::open(&path).unwrap();
                    assert_eq!(journal.undo_entries(old.id).unwrap(), old.entries);
                });
            }
        });
        assert_eq!(number(&db, "SELECT count(*) FROM entries"), 2);
        number(&db, "PRAGMA schema_version")
    });
    assert_eq!(counters[0], counters[1]);
}

#[test]
fn the_schema_refuses_impossible_items() {
    let (_dir, path) = temp();
    drop(Journal::open(&path).unwrap());
    let db = Connection::open(&path).unwrap();
    db.execute("INSERT INTO requests (id) VALUES ('r')", [])
        .unwrap();
    let mut position = 0;
    let mut insert = |kind: &str, values: &str| {
        position += 1;
        db.execute(
            &format!(
                "INSERT INTO entries (id, request_id, position, meal, date, kind, food_id, quantity,
                                      name, kcal, protein_g, carbs_g, fat_g)
                 VALUES ('{position}', 'r', {position}, 'lunch', '2026-01-01', '{kind}', {values})"
            ),
            [],
        )
        .is_ok()
    };
    for (kind, values, valid) in [
        ("product", "'p', 1.0, NULL, NULL, NULL, NULL, NULL", true),
        ("recipe", "'r', 1.0, NULL, NULL, NULL, NULL, NULL", true),
        ("quick", "NULL, NULL, 'Cake', 250.0, NULL, NULL, NULL", true),
        ("quick", "NULL, NULL, 'Cake', 250.0, 1.0, 2.0, 3.0", true),
        ("product", "NULL, 1.0, NULL, NULL, NULL, NULL, NULL", false),
        ("recipe", "'r', NULL, NULL, NULL, NULL, NULL, NULL", false),
        ("recipe", "'r', 1.0, 'Cake', NULL, NULL, NULL, NULL", false),
        ("product", "'p', 1.0, NULL, NULL, NULL, NULL, 3.0", false),
        ("quick", "NULL, NULL, 'Cake', NULL, 1.0, NULL, NULL", false),
        ("quick", "NULL, NULL, NULL, 250.0, NULL, NULL, NULL", false),
        ("quick", "'p', NULL, 'Cake', 250.0, NULL, NULL, NULL", false),
        ("snack", "'p', 1.0, NULL, NULL, NULL, NULL, NULL", false),
    ] {
        assert_eq!(insert(kind, values), valid, "{kind} {values}");
    }
}
