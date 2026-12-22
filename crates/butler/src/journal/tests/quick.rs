//! Meals with quick entries, which have no ID of a food and may lack macros.
use super::*;

fn quick(name: &str, kcal: f64, macros: [Option<f64>; 3]) -> Entry {
    let [protein_g, carbs_g, fat_g] = macros;
    Entry {
        item: Item::Quick {
            name: name.into(),
            kcal,
            protein_g,
            carbs_g,
            fat_g,
        },
        ..entry(1, 1.0, 1)
    }
}

/// Carbs were not given.
fn cake() -> Entry {
    quick("Cake", 250.5, [Some(0.1 + 0.2), None, Some(0.0)])
}

fn meal() -> Vec<Entry> {
    let recipe = Entry {
        item: Item::Recipe {
            recipe_id: Uuid::from_u128(1),
            portions: 0.5,
        },
        ..entry(1, 1.0, 1)
    };
    vec![entry(1, 150.0, 1), recipe, cake()]
}

async fn applied_meal(diary: &Fake) -> (Journal, Uuid, Vec<Entry>) {
    let (journal, id, entries) = (Journal::memory().unwrap(), Uuid::new_v4(), meal());
    let receipt = journal.submit(diary, id, &entries).await.unwrap();
    assert_eq!(receipt.status, Status::Applied);
    (journal, id, entries)
}

#[tokio::test]
async fn a_meal_of_every_kind_is_written_once_and_undone_once() {
    let diary = Fake::new();
    // The same food logged by someone else has another ID.
    let foreign = cake();
    diary.stored.lock().unwrap().push(foreign.clone());
    let (journal, id, entries) = applied_meal(&diary).await;
    assert_eq!(journal.undo_entries(id).unwrap(), entries);

    let mut replay = with_new_ids(&entries);
    replay.reverse();
    let receipt = journal.submit(&diary, id, &replay).await.unwrap();
    assert_eq!((receipt.status, diary.adds()), (Status::Applied, 1));

    for _ in 0..2 {
        let undo = journal.undo(&diary, id).await.unwrap();
        assert_eq!(undo.status, Status::Undone);
    }
    assert_eq!(diary.stored(), [foreign]);
    let ids: Vec<_> = entries.iter().map(|e| e.id).collect();
    assert_eq!(diary.removed(), [ids]);
    let late = journal.submit(&diary, id, &replay).await.unwrap();
    assert_eq!((late.status, diary.adds()), (Status::Undone, 1));
}

#[tokio::test]
async fn invalid_quick_entries_never_reach_the_diary() {
    let (journal, diary) = (Journal::memory().unwrap(), Fake::new());
    for bad in [
        quick("", 1.0, [None; 3]),
        quick(" ", 1.0, [None; 3]),
        quick("Ca\nke", 1.0, [None; 3]),
        quick("Cake", -1.0, [None; 3]),
        quick("Cake", f64::NAN, [None; 3]),
        quick("Cake", f64::INFINITY, [None; 3]),
        quick("Cake", 1.0, [Some(-1.0), None, None]),
        quick("Cake", 1.0, [None, Some(f64::NAN), None]),
        quick("Cake", 1.0, [None, None, Some(f64::INFINITY)]),
    ] {
        let id = Uuid::new_v4();
        let result = journal.submit(&diary, id, &[entry(1, 1.0, 1), bad]).await;
        assert_eq!(result, Err(JournalError::InvalidRequest));
        assert_eq!(journal.undo_entries(id), Err(JournalError::UnknownRequest));
    }
    assert_eq!(diary.adds(), 0);
    let nothing = [quick("Water", 0.0, [None; 3])];
    let receipt = journal.submit(&diary, Uuid::new_v4(), &nothing).await;
    assert_eq!(receipt.unwrap().status, Status::Applied);
}

#[tokio::test]
async fn other_names_values_or_missing_macros_conflict() {
    let diary = Fake::new();
    let (journal, id, entries) = applied_meal(&diary).await;
    for other in [
        quick("Cakes", 250.5, [Some(0.1 + 0.2), None, Some(0.0)]),
        quick("Cake", 250.0, [Some(0.1 + 0.2), None, Some(0.0)]),
        quick("Cake", 250.5, [Some(0.1 + 0.2), Some(0.0), Some(0.0)]),
        quick("Cake", 250.5, [Some(0.1 + 0.2), None, None]),
    ] {
        let mut asked = with_new_ids(&entries);
        asked[2].item = other.item;
        let result = journal.submit(&diary, id, &asked).await;
        assert_eq!(result, Err(JournalError::Conflict), "{asked:?}");
    }
    assert_eq!(diary.adds(), 1);
}

#[tokio::test]
async fn macros_added_by_the_diary_prevent_neither_success_nor_undo() {
    let (journal, diary) = (Journal::memory().unwrap(), Fake::new());
    let (id, entries) = (Uuid::new_v4(), vec![cake()]);
    *diary.read_error.lock().unwrap() = Some(DiaryError::Unavailable);
    let blind = journal.submit(&diary, id, &entries).await.unwrap();
    assert_eq!(blind.status, Status::Unconfirmed);
    *diary.read_error.lock().unwrap() = None;

    // The last digits may get lost too.
    diary.stored.lock().unwrap()[0].item =
        quick("Cake", 250.5, [Some(0.3), Some(31.0), Some(0.0)]).item;
    let seen = journal.submit(&diary, id, &entries).await.unwrap();
    assert_eq!((seen.status, diary.adds()), (Status::Applied, 1));
    let undo = journal.undo(&diary, id).await.unwrap();
    assert_eq!(undo.status, Status::Undone);
    assert!(diary.stored().is_empty());
}

#[tokio::test]
async fn a_changed_or_missing_sent_value_is_neither_applied_nor_removed() {
    let changed = Err(JournalError::EntryChanged);
    let sent = [Some(0.1 + 0.2), None, Some(0.0)];
    let mut moved = cake();
    moved.meal = Meal::Dinner;
    for now in [
        quick("Cheesecake", 250.5, sent),
        quick("cake", 250.5, sent),
        quick("Cake", 251.0, sent),
        quick("Cake", 250.5, [Some(3.0), None, Some(0.0)]),
        quick("Cake", 250.5, [Some(0.1 + 0.2), None, Some(0.5)]),
        quick("Cake", 250.5, [None, None, Some(0.0)]),
        // A sent zero is a value like any other.
        quick("Cake", 250.5, [Some(0.1 + 0.2), None, None]),
        moved,
        entry(1, 250.5, 1),
    ] {
        // Once seen before the change, and once never seen unchanged.
        for seen in [true, false] {
            let (journal, diary) = (Journal::memory().unwrap(), Fake::new());
            let (id, entries) = (Uuid::new_v4(), meal());
            *diary.read_error.lock().unwrap() = (!seen).then_some(DiaryError::Unavailable);
            journal.submit(&diary, id, &entries).await.unwrap();
            *diary.read_error.lock().unwrap() = None;
            diary.stored.lock().unwrap()[2] = Entry {
                id: entries[2].id,
                ..now.clone()
            };
            assert_eq!(journal.undo(&diary, id).await, changed, "{now:?}");
            if !seen {
                let replay = journal.submit(&diary, id, &entries).await;
                assert_eq!(replay, changed, "{now:?}");
            }
            assert_eq!((diary.adds(), diary.removed().len()), (1, 0));
            assert_eq!(diary.stored().len(), 3);
        }
    }
}

#[tokio::test]
async fn another_time_or_an_unreadable_own_row_prevents_undo_but_rows_of_others_do_not() {
    let diary = Fake::new();
    let (journal, id, entries) = applied_meal(&diary).await;
    let own = entries[2].id;
    *diary.retimed.lock().unwrap() = vec![own];
    let undo = journal.undo(&diary, id).await;
    assert_eq!(undo, Err(JournalError::EntryChanged));
    diary.retimed.lock().unwrap().clear();

    let hidden = Err(JournalError::Diary(DiaryError::InvalidResponse));
    *diary.unreadable.lock().unwrap() = vec![own];
    assert_eq!(journal.undo(&diary, id).await, hidden);
    diary.unreadable.lock().unwrap().clear();
    diary.incomplete.store(true, SeqCst);
    assert_eq!(journal.undo(&diary, id).await, hidden);
    diary.incomplete.store(false, SeqCst);
    assert!(diary.removed().is_empty());
    assert_eq!(diary.stored(), entries);

    let foreign = cake();
    diary.stored.lock().unwrap().push(foreign.clone());
    *diary.retimed.lock().unwrap() = vec![foreign.id];
    *diary.unreadable.lock().unwrap() = vec![Uuid::new_v4()];
    let undo = journal.undo(&diary, id).await.unwrap();
    assert_eq!(undo.status, Status::Undone);
    assert_eq!(diary.stored(), [foreign]);
}

#[tokio::test]
async fn timeouts_and_refusals_are_reconciled_by_reading() {
    for (landed, error, expected) in [
        (3, DiaryError::Unavailable, Status::Applied),
        (2, DiaryError::Unavailable, Status::Partial),
        (0, DiaryError::Unavailable, Status::Unconfirmed),
        (2, DiaryError::RejectedStatus(422), Status::Partial),
        (0, DiaryError::RejectedStatus(422), Status::Rejected),
    ] {
        let journal = Journal::memory().unwrap();
        let diary = Fake::failing_add(landed, error);
        let (id, entries) = (Uuid::new_v4(), meal());
        for _ in 0..2 {
            let receipt = journal.submit(&diary, id, &entries).await.unwrap();
            assert_eq!(receipt.status, expected, "{landed} {error}");
        }
        *diary.stored.lock().unwrap() = entries.clone();
        let late = journal.submit(&diary, id, &entries).await.unwrap();
        assert_eq!((late.status, diary.adds()), (Status::Applied, 1));
    }
}

#[tokio::test]
async fn crash_between_reservation_and_sending_is_never_made_up_for() {
    let (_dir, path) = temp();
    let (diary, id, entries) = (Fake::new(), Uuid::new_v4(), meal());
    let journal = Journal::open(&path).unwrap();
    assert_eq!(journal.reserve(id, &entries), Ok(true));
    drop(journal);

    let journal = Journal::open(&path).unwrap();
    assert_eq!(journal.undo_entries(id).unwrap(), entries);
    for _ in 0..2 {
        let replay = with_new_ids(&entries);
        let receipt = journal.submit(&diary, id, &replay).await.unwrap();
        assert_eq!(receipt.status, Status::Unconfirmed);
    }
    let undo = journal.undo(&diary, id).await.unwrap();
    assert_eq!(undo.status, Status::Unconfirmed);
    assert_eq!((diary.adds(), diary.removed().len()), (0, 0));
}

#[tokio::test]
async fn crash_while_sending_or_undoing_continues_after_restart() {
    for (landed, expected) in [(0, Status::Unconfirmed), (3, Status::Applied)] {
        let (_dir, path) = temp();
        let (diary, id, entries) = (Fake::new(), Uuid::new_v4(), meal());
        diary.on_add.lock().unwrap().effective = landed;
        diary.hold.store(true, SeqCst);
        let journal = Journal::open(&path).unwrap();
        let write = journal.submit(&diary, id, &entries);
        let write = tokio::time::timeout(Duration::from_millis(50), write).await;
        assert!(write.is_err());
        drop(journal);

        let journal = Journal::open(&path).unwrap();
        let replay = journal.submit(&diary, id, &entries).await.unwrap();
        assert_eq!((replay.status, diary.adds()), (expected, 1));
        if landed == 0 {
            continue;
        }
        // The quick entry is the last one, so it is still there after the crash.
        diary.on_remove.lock().unwrap().effective = 2;
        let undo = journal.undo(&diary, id);
        let undo = tokio::time::timeout(Duration::from_millis(50), undo).await;
        assert!(undo.is_err());
        drop(journal);

        diary.hold.store(false, SeqCst);
        *diary.on_remove.lock().unwrap() = OK;
        let journal = Journal::open(&path).unwrap();
        let replay = journal.submit(&diary, id, &entries).await.unwrap();
        assert_eq!(replay.status, Status::UndoUnconfirmed);
        let undo = journal.undo(&diary, id).await.unwrap();
        assert_eq!(undo.status, Status::Undone);
        assert!(diary.stored().is_empty());
        assert_eq!(diary.adds(), 1);
        assert_eq!(diary.removed()[1..], [vec![entries[2].id]]);
    }
}
