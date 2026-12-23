use std::{
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    time::Duration,
};

use async_trait::async_trait;
use butler_core::{
    Day, DayTotals, Entries, Meal, Product, Recipe, Weighing,
    exercise::Exercises,
    intake::Intakes,
    recent::RecentFoods,
    saved::{SavedFoods, SavedKind},
    track::{Kind, Measurements},
};
use jiff::civil::Date;
use tempfile::TempDir;

use super::*;

mod measurements;
mod quick;
mod recipes;
mod upgrade;
mod water;

/// How the next writes behave: how many items take effect, then which result is returned.
#[derive(Clone, Copy)]
struct Script {
    effective: usize,
    result: Result<(), DiaryError>,
}

const OK: Script = Script {
    effective: usize::MAX,
    result: Ok(()),
};

struct Fake {
    stored: Mutex<Vec<Entry>>,
    measured: Mutex<Vec<Measurement>>,
    water: Mutex<u32>,
    water_reads: Mutex<usize>,
    water_posts: Mutex<Vec<(jiff::civil::DateTime, u32)>>,
    adds: Mutex<usize>,
    removed: Mutex<Vec<Vec<Uuid>>>,
    on_add: Mutex<Script>,
    on_remove: Mutex<Script>,
    read_error: Mutex<Option<DiaryError>>,
    /// While set, writes take effect but do not return.
    hold: AtomicBool,
    /// Listed by ID only, whether stored or not.
    unreadable: Mutex<Vec<Uuid>>,
    /// Stored recipes and quick entries that are not at the time they were written with.
    retimed: Mutex<Vec<Uuid>>,
    /// While set, the lists of recipes and quick entries are missing.
    incomplete: AtomicBool,
}

impl Fake {
    fn new() -> Self {
        Self {
            stored: Mutex::default(),
            measured: Mutex::default(),
            water: Mutex::default(),
            water_reads: Mutex::default(),
            water_posts: Mutex::default(),
            adds: Mutex::default(),
            removed: Mutex::default(),
            on_add: Mutex::new(OK),
            on_remove: Mutex::new(OK),
            read_error: Mutex::default(),
            hold: AtomicBool::new(false),
            unreadable: Mutex::default(),
            retimed: Mutex::default(),
            incomplete: AtomicBool::new(false),
        }
    }

    fn failing_add(effective: usize, error: DiaryError) -> Self {
        let fake = Self::new();
        *fake.on_add.lock().unwrap() = Script {
            effective,
            result: Err(error),
        };
        fake
    }

    fn adds(&self) -> usize {
        *self.adds.lock().unwrap()
    }

    fn removed(&self) -> Vec<Vec<Uuid>> {
        self.removed.lock().unwrap().clone()
    }

    fn stored(&self) -> Vec<Entry> {
        self.stored.lock().unwrap().clone()
    }

    async fn wait(&self) {
        while self.hold.load(SeqCst) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}

#[async_trait]
impl Diary for Fake {
    async fn day(&self, _: Date) -> Result<Day, DiaryError> {
        unreachable!()
    }
    async fn nutrients_daily(&self, _: Date, _: Date) -> Result<Vec<DayTotals>, DiaryError> {
        unreachable!()
    }
    async fn weighings(&self, _: Date, _: Date) -> Result<Vec<Weighing>, DiaryError> {
        unreachable!()
    }
    async fn search(&self, _: &str) -> Result<Vec<Product>, DiaryError> {
        unreachable!()
    }
    async fn product(&self, _: Uuid) -> Result<Product, DiaryError> {
        unreachable!()
    }
    async fn recipe(&self, _: Uuid) -> Result<Recipe, DiaryError> {
        unreachable!()
    }
    async fn entries(&self, date: Date) -> Result<Entries, DiaryError> {
        if let Some(error) = *self.read_error.lock().unwrap() {
            return Err(error);
        }
        let other_ids = self.unreadable.lock().unwrap().clone();
        let complete = !self.incomplete.load(SeqCst);
        let hidden = |e: &Entry| other_ids.contains(&e.id) || (!complete && !is_product(e));
        Ok(Entries {
            rows: self
                .stored()
                .into_iter()
                .filter(|e| e.date == date && !hidden(e))
                .collect(),
            other_ids,
            retimed_ids: self.retimed.lock().unwrap().clone(),
            complete,
        })
    }
    async fn intakes(&self, _: Date) -> Result<Intakes, DiaryError> {
        unreachable!()
    }
    async fn exercises(&self, _: Date) -> Result<Exercises, DiaryError> {
        unreachable!()
    }
    async fn recent_foods(&self, _: Option<Meal>) -> Result<RecentFoods, DiaryError> {
        unreachable!()
    }
    async fn saved_foods(&self, _: SavedKind, _: Option<&str>) -> Result<SavedFoods, DiaryError> {
        unreachable!()
    }
    async fn add(&self, entries: &[Entry]) -> Result<(), DiaryError> {
        *self.adds.lock().unwrap() += 1;
        let script = *self.on_add.lock().unwrap();
        self.stored
            .lock()
            .unwrap()
            .extend(entries.iter().take(script.effective).cloned());
        self.wait().await;
        script.result
    }
    async fn remove(&self, ids: &[Uuid]) -> Result<(), DiaryError> {
        self.removed.lock().unwrap().push(ids.to_vec());
        let script = *self.on_remove.lock().unwrap();
        let gone: Vec<_> = ids.iter().take(script.effective).collect();
        self.stored
            .lock()
            .unwrap()
            .retain(|e| !gone.contains(&&e.id));
        self.wait().await;
        script.result
    }
    async fn measurements(&self, kind: Kind, date: Date) -> Result<Measurements, DiaryError> {
        if let Some(error) = *self.read_error.lock().unwrap() {
            return Err(error);
        }
        let other_ids = self.unreadable.lock().unwrap().clone();
        let mut rows = self.measured.lock().unwrap().clone();
        rows.retain(|row| {
            row.value.kind() == kind && row.at.date() == date && !other_ids.contains(&row.id)
        });
        Ok(Measurements {
            rows,
            unreadable: other_ids.into_iter().map(Some).collect(),
            ..Measurements::default()
        })
    }
    async fn water(&self, _: Date) -> Result<u32, DiaryError> {
        *self.water_reads.lock().unwrap() += 1;
        if let Some(error) = *self.read_error.lock().unwrap() {
            return Err(error);
        }
        Ok(*self.water.lock().unwrap())
    }
    async fn set_water(&self, at: jiff::civil::DateTime, total_ml: u32) -> Result<(), DiaryError> {
        self.water_posts.lock().unwrap().push((at, total_ml));
        let script = *self.on_add.lock().unwrap();
        if script.effective > 0 {
            *self.water.lock().unwrap() = total_ml;
        }
        self.wait().await;
        script.result
    }
    async fn record(&self, measurement: &Measurement) -> Result<(), DiaryError> {
        *self.adds.lock().unwrap() += 1;
        let script = *self.on_add.lock().unwrap();
        if script.effective > 0 {
            self.measured.lock().unwrap().push(measurement.clone());
        }
        self.wait().await;
        script.result
    }
    async fn erase(&self, kind: Kind, id: Uuid) -> Result<(), DiaryError> {
        self.removed.lock().unwrap().push(vec![id]);
        let script = *self.on_remove.lock().unwrap();
        if script.effective > 0 {
            let is_gone = |row: &Measurement| row.id == id && row.value.kind() == kind;
            self.measured.lock().unwrap().retain(|row| !is_gone(row));
        }
        self.wait().await;
        script.result
    }
}

fn entry(product: u128, amount: f64, day: i8) -> Entry {
    Entry {
        id: Uuid::new_v4(),
        item: Item::Product {
            product_id: Uuid::from_u128(product),
            amount,
        },
        meal: Meal::Lunch,
        date: Date::new(2026, 1, day).unwrap(),
    }
}

fn is_product(entry: &Entry) -> bool {
    matches!(entry.item, Item::Product { .. })
}

/// Changes how much was eaten, as an edit in the app would.
fn set_amount(entry: &mut Entry, new: f64) {
    match &mut entry.item {
        Item::Product { amount, .. } => *amount = new,
        Item::Recipe { portions, .. } => *portions = new,
        Item::Quick { kcal, .. } => *kcal = new,
    }
}

fn two() -> Vec<Entry> {
    vec![entry(1, 0.1 + 0.2, 1), entry(2, 50.0, 2)]
}

fn with_new_ids(entries: &[Entry]) -> Vec<Entry> {
    entries
        .iter()
        .map(|e| Entry {
            id: Uuid::new_v4(),
            ..e.clone()
        })
        .collect()
}

fn temp() -> (TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.db");
    (dir, path)
}

#[test]
fn file_name_stays_stable_for_existing_journals() {
    // Computed independently of the implementation. The leading zero byte must be kept.
    let expected = "0085697974f36e7f16cb8dd4e307558f0b8af9b398fe2dd0c73a517dace5a124.sqlite3";
    assert_eq!(file_name("synthetic-40@example.test"), expected);
    assert_eq!(file_name("  Synthetic-40@Example.TEST\n"), expected);
}

#[tokio::test]
async fn replay_with_new_entry_ids_writes_once() {
    let (journal, diary, id, entries) = (
        Journal::memory().unwrap(),
        Fake::new(),
        Uuid::new_v4(),
        two(),
    );
    let first = journal.submit(&diary, id, &entries).await.unwrap();
    assert_eq!(
        first,
        Receipt {
            request_id: id,
            status: Status::Applied
        }
    );
    let mut replay = with_new_ids(&entries);
    replay.reverse();
    assert_eq!(journal.submit(&diary, id, &replay).await.unwrap(), first);
    assert_eq!(diary.adds(), 1);
    assert_eq!(diary.stored(), entries);
}

#[tokio::test]
async fn reused_request_or_entry_id_conflicts() {
    let (journal, diary, id, entries) = (
        Journal::memory().unwrap(),
        Fake::new(),
        Uuid::new_v4(),
        two(),
    );
    journal.submit(&diary, id, &entries).await.unwrap();
    let other = [entry(1, 99.0, 1)];
    assert_eq!(
        journal.submit(&diary, id, &other).await,
        Err(JournalError::Conflict)
    );
    let reused = journal.submit(&diary, Uuid::new_v4(), &entries).await;
    assert_eq!(reused, Err(JournalError::Conflict));
    assert_eq!(diary.adds(), 1);
}

#[tokio::test]
async fn invalid_requests_never_reach_the_diary() {
    let (journal, diary) = (Journal::memory().unwrap(), Fake::new());
    let twin = entry(1, 1.0, 1);
    for bad in [
        vec![],
        vec![entry(1, 0.0, 1)],
        vec![entry(1, f64::NAN, 1)],
        vec![entry(1, f64::INFINITY, 1)],
        vec![twin.clone(), twin],
    ] {
        let result = journal.submit(&diary, Uuid::new_v4(), &bad).await;
        assert_eq!(result, Err(JournalError::InvalidRequest));
    }
    assert_eq!(diary.adds(), 0);
}

#[tokio::test]
async fn timeout_is_reconciled_by_reading() {
    for (landed, expected) in [
        (2, Status::Applied),
        (1, Status::Partial),
        (0, Status::Unconfirmed),
    ] {
        let journal = Journal::memory().unwrap();
        let diary = Fake::failing_add(landed, DiaryError::Unavailable);
        let (id, entries) = (Uuid::new_v4(), two());
        assert_eq!(
            journal.submit(&diary, id, &entries).await.unwrap().status,
            expected
        );
        assert_eq!(
            journal.submit(&diary, id, &entries).await.unwrap().status,
            expected
        );
        assert_eq!(diary.adds(), 1);
        // The delayed write arrives after all.
        *diary.stored.lock().unwrap() = entries.clone();
        let late = journal.submit(&diary, id, &entries).await.unwrap();
        assert_eq!(late.status, Status::Applied);
        assert_eq!(diary.adds(), 1);
    }
}

#[tokio::test]
async fn refusal_is_only_reported_after_reading() {
    let journal = Journal::memory().unwrap();
    let diary = Fake::failing_add(0, DiaryError::Rejected);
    *diary.read_error.lock().unwrap() = Some(DiaryError::Unavailable);
    let (id, entries) = (Uuid::new_v4(), two());
    let blind = journal.submit(&diary, id, &entries).await.unwrap();
    assert_eq!(blind.status, Status::Unconfirmed);
    *diary.read_error.lock().unwrap() = None;
    let seen = journal.submit(&diary, id, &entries).await.unwrap();
    assert_eq!(seen.status, Status::Rejected);
    assert_eq!(diary.adds(), 1);
}

#[tokio::test]
async fn crash_during_write_is_not_resent_after_restart() {
    for landed in [0, 2] {
        let (_dir, path) = temp();
        let (diary, id, entries) = (Fake::new(), Uuid::new_v4(), two());
        diary.on_add.lock().unwrap().effective = landed;
        diary.hold.store(true, SeqCst);
        let journal = Journal::open(&path).unwrap();
        let write = journal.submit(&diary, id, &entries);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), write)
                .await
                .is_err()
        );
        drop(journal);

        let journal = Journal::open(&path).unwrap();
        let replay = journal
            .submit(&diary, id, &with_new_ids(&entries))
            .await
            .unwrap();
        let expected = if landed == 2 {
            Status::Applied
        } else {
            Status::Unconfirmed
        };
        assert_eq!(replay.status, expected);
        assert_eq!(diary.adds(), 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn separate_connections_racing_write_once() {
    let (_dir, path) = temp();
    let diary = std::sync::Arc::new(Fake::new());
    let (id, entries) = (Uuid::new_v4(), two());
    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let (path, diary, entries) = (path.clone(), diary.clone(), with_new_ids(&entries));
            tokio::spawn(async move {
                let journal = Journal::open(&path).unwrap();
                journal.submit(&*diary, id, &entries).await.unwrap();
            })
        })
        .collect();
    for task in tasks {
        task.await.unwrap();
    }
    assert_eq!(diary.adds(), 1);
    let journal = Journal::open(&path).unwrap();
    let replay = journal.submit(&*diary, id, &entries).await.unwrap();
    assert_eq!(replay.status, Status::Applied);
}

async fn applied(diary: &Fake) -> (Journal, Uuid, Vec<Entry>) {
    let (journal, id, entries) = (Journal::memory().unwrap(), Uuid::new_v4(), two());
    let receipt = journal.submit(diary, id, &entries).await.unwrap();
    assert_eq!(receipt.status, Status::Applied);
    (journal, id, entries)
}

#[tokio::test]
async fn undo_removes_only_own_entries_once() {
    let diary = Fake::new();
    let foreign = entry(1, 0.3, 1);
    diary.stored.lock().unwrap().push(foreign.clone());
    let (journal, id, entries) = applied(&diary).await;
    assert_eq!(journal.undo_entries(id).unwrap(), entries);
    for _ in 0..2 {
        assert_eq!(
            journal.undo(&diary, id).await.unwrap().status,
            Status::Undone
        );
    }
    assert_eq!(diary.stored(), [foreign]);
    assert_eq!(diary.removed().len(), 1);
    // A late replay of the write must not bring the entries back.
    let replay = journal.submit(&diary, id, &entries).await.unwrap();
    assert_eq!(replay.status, Status::Undone);
    assert_eq!(diary.adds(), 1);
}

#[tokio::test]
async fn undo_needs_a_known_request() {
    let (journal, diary) = (Journal::memory().unwrap(), Fake::new());
    let id = Uuid::new_v4();
    assert_eq!(journal.undo_entries(id), Err(JournalError::UnknownRequest));
    assert_eq!(
        journal.undo(&diary, id).await,
        Err(JournalError::UnknownRequest)
    );
}

#[tokio::test]
async fn undo_leaves_everything_if_an_entry_changed() {
    let diary = Fake::new();
    let (journal, id, _) = applied(&diary).await;
    set_amount(&mut diary.stored.lock().unwrap()[1], 75.0);
    assert_eq!(
        journal.undo(&diary, id).await,
        Err(JournalError::EntryChanged)
    );
    assert!(diary.removed().is_empty());
    set_amount(&mut diary.stored.lock().unwrap()[1], 50.0);
    assert_eq!(
        journal.undo(&diary, id).await.unwrap().status,
        Status::Undone
    );
}

#[tokio::test]
async fn undo_never_sends_ids_it_cannot_see() {
    let diary = Fake::new();
    let (journal, id, entries) = applied(&diary).await;
    diary.stored.lock().unwrap().remove(0);
    assert_eq!(
        journal.undo(&diary, id).await.unwrap().status,
        Status::Undone
    );
    assert_eq!(diary.removed(), [vec![entries[1].id]]);
}

#[tokio::test]
async fn failed_read_prevents_undo() {
    let diary = Fake::new();
    let (journal, id, _) = applied(&diary).await;
    *diary.read_error.lock().unwrap() = Some(DiaryError::Unavailable);
    let error = journal.undo(&diary, id).await.unwrap_err();
    assert_eq!(error, JournalError::Diary(DiaryError::Unavailable));
    assert!(diary.removed().is_empty());
}

#[tokio::test]
async fn undo_timeout_is_reconciled_by_reading() {
    for (effective, expected) in [(2, Status::Undone), (1, Status::UndoUnconfirmed)] {
        let diary = Fake::new();
        let (journal, id, entries) = applied(&diary).await;
        *diary.on_remove.lock().unwrap() = Script {
            effective,
            result: Err(DiaryError::Unavailable),
        };
        assert_eq!(journal.undo(&diary, id).await.unwrap().status, expected);
        *diary.on_remove.lock().unwrap() = OK;
        assert_eq!(
            journal.undo(&diary, id).await.unwrap().status,
            Status::Undone
        );
        if effective == 1 {
            // Only the entry that is still there is removed by the retry.
            assert_eq!(diary.removed()[1], [entries[1].id]);
        } else {
            assert_eq!(diary.removed().len(), 1);
        }
    }
}

#[tokio::test]
async fn crash_during_undo_continues_after_restart() {
    let (_dir, path) = temp();
    let (diary, id, entries) = (Fake::new(), Uuid::new_v4(), two());
    let journal = Journal::open(&path).unwrap();
    journal.submit(&diary, id, &entries).await.unwrap();
    diary.hold.store(true, SeqCst);
    let undo = journal.undo(&diary, id);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), undo)
            .await
            .is_err()
    );
    drop(journal);
    diary.hold.store(false, SeqCst);

    let journal = Journal::open(&path).unwrap();
    let replay = journal.submit(&diary, id, &entries).await.unwrap();
    assert_eq!(replay.status, Status::UndoUnconfirmed);
    assert_eq!(
        journal.undo(&diary, id).await.unwrap().status,
        Status::Undone
    );
    assert_eq!((diary.adds(), diary.removed().len()), (1, 1));
}

#[tokio::test]
async fn undo_of_an_open_write_stays_open_until_late_entries_are_gone() {
    let journal = Journal::memory().unwrap();
    let diary = Fake::failing_add(1, DiaryError::Unavailable);
    let (id, entries) = (Uuid::new_v4(), two());
    journal.submit(&diary, id, &entries).await.unwrap();
    let undo = journal.undo(&diary, id).await.unwrap();
    assert_eq!(undo.status, Status::UndoUnconfirmed);
    diary.stored.lock().unwrap().push(entries[1].clone());
    assert_eq!(
        journal.undo(&diary, id).await.unwrap().status,
        Status::Undone
    );
    assert!(diary.stored().is_empty());
}

#[tokio::test]
async fn undo_without_visible_entries_keeps_the_write_status() {
    for (error, expected) in [
        (DiaryError::Unavailable, Status::Unconfirmed),
        (DiaryError::Rejected, Status::Rejected),
        (DiaryError::RejectedStatus(422), Status::Rejected),
    ] {
        let (journal, diary) = (Journal::memory().unwrap(), Fake::failing_add(0, error));
        let id = Uuid::new_v4();
        journal.submit(&diary, id, &two()).await.unwrap();
        assert_eq!(journal.undo(&diary, id).await.unwrap().status, expected);
        assert!(diary.removed().is_empty());
    }
}

#[tokio::test]
async fn undo_during_a_running_write_is_not_lost() {
    let journal = Journal::memory().unwrap();
    let (diary, id, entries) = (Fake::new(), Uuid::new_v4(), two());
    diary.on_add.lock().unwrap().effective = 1;
    diary.hold.store(true, SeqCst);
    let write = journal.submit(&diary, id, &entries);
    let undo = async {
        while diary.adds() == 0 {
            tokio::task::yield_now().await;
        }
        diary.hold.store(false, SeqCst);
        let status = journal.undo(&diary, id).await.unwrap().status;
        // The second entry arrives just before the write is acknowledged.
        diary.stored.lock().unwrap().push(entries[1].clone());
        status
    };
    let (written, undone) = tokio::join!(write, undo);
    assert_eq!(undone, Status::UndoUnconfirmed);
    assert_eq!(written.unwrap().status, Status::UndoUnconfirmed);
    assert_eq!(
        journal.undo(&diary, id).await.unwrap().status,
        Status::Undone
    );
    assert!(diary.stored().is_empty());
}

#[test]
fn journal_is_shareable_and_errors_are_private() {
    fn shareable<T: Send + Sync>() {}
    shareable::<Journal>();
    let (dir, _) = temp();
    let path = dir.path().join("missing-secret").join("journal.db");
    let error = Journal::open(&path).err().unwrap();
    assert!(!format!("{error} {error:?}").contains("secret"));
    let receipt = Receipt {
        request_id: Uuid::nil(),
        status: Status::UndoUnconfirmed,
    };
    assert_eq!(
        serde_json::to_string(&receipt).unwrap(),
        r#"{"request_id":"00000000-0000-0000-0000-000000000000","status":"undo_unconfirmed"}"#
    );
}

#[cfg(unix)]
#[test]
fn journal_file_is_only_readable_by_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    let (_dir, path) = temp();
    let _journal = Journal::open(&path).unwrap();
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
}

#[tokio::test]
async fn successful_http_status_does_not_prove_a_batch_was_applied() {
    let diary = Fake::new();
    diary.on_add.lock().unwrap().effective = 1;
    let journal = Journal::memory().unwrap();
    let reply = journal
        .submit(&diary, Uuid::new_v4(), &two())
        .await
        .unwrap();
    assert_eq!(reply.status, Status::Partial);
}

#[tokio::test]
async fn check_for_missing_or_remaining_entries_before_reporting_undo() {
    let diary = Fake::new();
    let (journal, id, _) = applied(&diary).await;
    diary.stored.lock().unwrap().clear();
    assert_eq!(
        journal.undo(&diary, id).await.unwrap().status,
        Status::UndoUnconfirmed
    );
    let diary = Fake::new();
    let (journal, id, _) = applied(&diary).await;
    diary.on_remove.lock().unwrap().effective = 1;
    assert_eq!(
        journal.undo(&diary, id).await.unwrap().status,
        Status::UndoUnconfirmed
    );
}
