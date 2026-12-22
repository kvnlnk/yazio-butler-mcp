//! Meals that mix products and recipes, and rows that cannot be read.
use super::*;

fn portions(recipe: u128, portions: f64, day: i8) -> Entry {
    Entry {
        item: Item::Recipe {
            recipe_id: Uuid::from_u128(recipe),
            portions,
        },
        ..entry(1, 1.0, day)
    }
}

fn cake() -> Entry {
    Entry {
        item: Item::Quick {
            name: "Cake".into(),
            kcal: 250.5,
            protein_g: Some(3.0),
            carbs_g: None,
            fat_g: Some(0.0),
        },
        ..entry(1, 1.0, 1)
    }
}

/// The product and the first recipe share an ID, which must not confuse the two kinds.
fn mixed() -> Vec<Entry> {
    vec![
        entry(1, 150.0, 1),
        portions(1, 0.1 + 0.2, 1),
        portions(2, 1.5, 1),
    ]
}

async fn applied_mix(diary: &Fake) -> (Journal, Uuid, Vec<Entry>) {
    let (journal, id, entries) = (Journal::memory().unwrap(), Uuid::new_v4(), mixed());
    let receipt = journal.submit(diary, id, &entries).await.unwrap();
    assert_eq!(receipt.status, Status::Applied);
    (journal, id, entries)
}

const HIDDEN: JournalError = JournalError::Diary(DiaryError::InvalidResponse);

#[tokio::test]
async fn mixed_meal_is_written_once_and_undone_once() {
    let diary = Fake::new();
    let foreign = portions(1, 0.3, 1);
    diary.stored.lock().unwrap().push(foreign.clone());
    let (journal, id, entries) = applied_mix(&diary).await;
    assert_eq!(journal.undo_entries(id).unwrap(), entries);

    let mut replay = with_new_ids(&entries);
    replay.reverse();
    let receipt = journal.submit(&diary, id, &replay).await.unwrap();
    assert_eq!(receipt.status, Status::Applied);
    assert_eq!(diary.adds(), 1);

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
async fn other_kinds_portions_or_counts_conflict() {
    let diary = Fake::new();
    let (journal, id, entries) = applied_mix(&diary).await;
    let mut kind = with_new_ids(&entries);
    kind[1].item = Item::Product {
        product_id: Uuid::from_u128(1),
        amount: 0.1 + 0.2,
    };
    let mut quantity = with_new_ids(&entries);
    set_amount(&mut quantity[2], 1.0);
    let mut twice = with_new_ids(&entries);
    twice[2] = Entry {
        id: Uuid::new_v4(),
        ..twice[1].clone()
    };
    let mut more = with_new_ids(&entries);
    more.push(portions(2, 1.5, 1));
    let fewer = with_new_ids(&entries[..2]);
    for other in [kind, quantity, twice, more, fewer] {
        let result = journal.submit(&diary, id, &other).await;
        assert_eq!(result, Err(JournalError::Conflict), "{other:?}");
    }
    assert_eq!(diary.adds(), 1);
}

#[tokio::test]
async fn invalid_portions_and_quick_entries_never_reach_the_diary() {
    let (journal, diary) = (Journal::memory().unwrap(), Fake::new());
    for bad in [
        portions(1, 0.0, 1),
        portions(1, -1.0, 1),
        portions(1, f64::NAN, 1),
        portions(1, f64::INFINITY, 1),
        cake(),
    ] {
        let id = Uuid::new_v4();
        let result = journal.submit(&diary, id, &[entry(1, 1.0, 1), bad]).await;
        assert_eq!(result, Err(JournalError::InvalidRequest));
        assert_eq!(journal.undo_entries(id), Err(JournalError::UnknownRequest));
    }
    assert_eq!(diary.adds(), 0);
}

#[tokio::test]
async fn timeout_of_a_mixed_meal_is_reconciled_by_reading() {
    for (landed, expected) in [
        (3, Status::Applied),
        (2, Status::Partial),
        (1, Status::Partial),
        (0, Status::Unconfirmed),
    ] {
        let journal = Journal::memory().unwrap();
        let diary = Fake::failing_add(landed, DiaryError::Unavailable);
        let (id, entries) = (Uuid::new_v4(), mixed());
        for _ in 0..2 {
            let receipt = journal.submit(&diary, id, &entries).await.unwrap();
            assert_eq!(receipt.status, expected, "{landed}");
        }
        *diary.stored.lock().unwrap() = entries.clone();
        let late = journal.submit(&diary, id, &entries).await.unwrap();
        assert_eq!((late.status, diary.adds()), (Status::Applied, 1));
    }
}

#[tokio::test]
async fn an_unknown_recipe_is_a_definite_refusal() {
    let journal = Journal::memory().unwrap();
    let diary = Fake::failing_add(0, DiaryError::RecipeNotFound);
    let receipt = journal.submit(&diary, Uuid::new_v4(), &mixed()).await;
    assert_eq!(receipt.unwrap().status, Status::Rejected);
}

#[tokio::test]
async fn failed_read_back_is_unconfirmed_until_the_next_check() {
    let (journal, diary) = (Journal::memory().unwrap(), Fake::new());
    let (id, entries) = (Uuid::new_v4(), mixed());
    *diary.read_error.lock().unwrap() = Some(DiaryError::Unavailable);
    let blind = journal.submit(&diary, id, &entries).await.unwrap();
    assert_eq!(blind.status, Status::Unconfirmed);
    *diary.read_error.lock().unwrap() = None;
    let seen = journal.submit(&diary, id, &entries).await.unwrap();
    assert_eq!((seen.status, diary.adds()), (Status::Applied, 1));
}

#[tokio::test]
async fn undo_of_a_mixed_meal_leaves_everything_if_an_entry_changed() {
    let diary = Fake::new();
    let (journal, id, entries) = applied_mix(&diary).await;
    let mut moved = entries[2].clone();
    moved.meal = Meal::Dinner;
    let mut more = entries[2].clone();
    set_amount(&mut more, 2.0);
    let other_recipe = Entry {
        id: entries[2].id,
        ..portions(3, 1.5, 1)
    };
    let other_kind = Entry {
        id: entries[2].id,
        ..entry(2, 1.5, 1)
    };
    for changed in [moved, more, other_recipe, other_kind] {
        diary.stored.lock().unwrap()[2] = changed;
        let undo = journal.undo(&diary, id).await;
        assert_eq!(undo, Err(JournalError::EntryChanged));
        assert!(diary.removed().is_empty());
    }
    // Lost last digits are not a change.
    let mut rounded = entries[1].clone();
    set_amount(&mut rounded, 0.3);
    *diary.stored.lock().unwrap() = vec![entries[0].clone(), rounded, entries[2].clone()];
    let undo = journal.undo(&diary, id).await.unwrap();
    assert_eq!(undo.status, Status::Undone);
}

/// An undo that finds a changed entry must not vouch for the original one.
#[tokio::test]
async fn undo_of_an_open_write_never_records_a_changed_entry_as_seen() {
    let (journal, diary) = (Journal::memory().unwrap(), Fake::new());
    let (id, entries) = (Uuid::new_v4(), vec![portions(1, 1.5, 1)]);
    *diary.read_error.lock().unwrap() = Some(DiaryError::Unavailable);
    let blind = journal.submit(&diary, id, &entries).await.unwrap();
    assert_eq!(blind.status, Status::Unconfirmed);
    *diary.read_error.lock().unwrap() = None;

    set_amount(&mut diary.stored.lock().unwrap()[0], 2.0);
    let changed = Err(JournalError::EntryChanged);
    for _ in 0..2 {
        assert_eq!(journal.undo(&diary, id).await, changed);
        assert_eq!(journal.submit(&diary, id, &entries).await, changed);
    }
    // Not even an unreadable diary turns this into a success.
    *diary.read_error.lock().unwrap() = Some(DiaryError::Unavailable);
    let blind = journal.submit(&diary, id, &entries).await.unwrap();
    assert_eq!(blind.status, Status::Unconfirmed);
    assert_eq!((diary.adds(), diary.removed().len()), (1, 0));
    assert_eq!(diary.stored().len(), 1);
}

#[tokio::test]
async fn an_own_recipe_at_another_time_is_neither_applied_nor_removed() {
    let changed = Err(JournalError::EntryChanged);
    let (journal, diary) = (Journal::memory().unwrap(), Fake::new());
    let (id, entries) = (Uuid::new_v4(), mixed());
    *diary.retimed.lock().unwrap() = vec![entries[2].id];
    for _ in 0..2 {
        assert_eq!(journal.submit(&diary, id, &entries).await, changed);
        assert_eq!(journal.undo(&diary, id).await, changed);
    }
    assert_eq!((diary.adds(), diary.removed().len()), (1, 0));

    // The same applies to an entry that was moved after it had been observed.
    diary.retimed.lock().unwrap().clear();
    let seen = journal.submit(&diary, id, &entries).await.unwrap();
    assert_eq!(seen.status, Status::Applied);
    *diary.retimed.lock().unwrap() = vec![entries[2].id];
    assert_eq!(journal.undo(&diary, id).await, changed);
    assert!(diary.removed().is_empty());
    assert_eq!(diary.stored(), entries);

    // Rows of others can have any time.
    let foreign = portions(2, 1.5, 1);
    *diary.retimed.lock().unwrap() = vec![foreign.id];
    diary.stored.lock().unwrap().push(foreign.clone());
    let undo = journal.undo(&diary, id).await.unwrap();
    assert_eq!(undo.status, Status::Undone);
    assert_eq!(diary.stored(), [foreign]);
}

#[tokio::test]
async fn unreadable_rows_of_others_block_neither_logging_nor_undo() {
    let diary = Fake::new();
    diary.unreadable.lock().unwrap().push(Uuid::new_v4());
    let (journal, id, _) = applied_mix(&diary).await;
    let undo = journal.undo(&diary, id).await.unwrap();
    assert_eq!(undo.status, Status::Undone);
    assert!(diary.stored().is_empty());
}

#[tokio::test]
async fn an_unreadable_own_row_is_a_read_error_and_never_absent() {
    // Own products can show up as an unreadable row of another kind too.
    for position in 0..3 {
        let diary = Fake::new();
        let (journal, id, entries) = (Journal::memory().unwrap(), Uuid::new_v4(), mixed());
        *diary.unreadable.lock().unwrap() = vec![entries[position].id];
        for _ in 0..2 {
            let receipt = journal.submit(&diary, id, &entries).await.unwrap();
            assert_eq!(receipt.status, Status::Unconfirmed);
        }
        assert_eq!(journal.undo(&diary, id).await, Err(HIDDEN));
        assert!(diary.removed().is_empty());

        diary.unreadable.lock().unwrap().clear();
        let seen = journal.submit(&diary, id, &entries).await.unwrap();
        assert_eq!((seen.status, diary.adds()), (Status::Applied, 1));
        *diary.unreadable.lock().unwrap() = vec![entries[position].id];
        assert_eq!(journal.undo(&diary, id).await, Err(HIDDEN));
        assert!(diary.removed().is_empty());
    }
}

#[tokio::test]
async fn an_undo_that_leaves_an_unreadable_row_stays_unconfirmed() {
    let diary = Fake::new();
    let (journal, id, entries) = applied_mix(&diary).await;
    diary.on_remove.lock().unwrap().effective = 2;
    diary.hold.store(true, SeqCst);
    let undo = journal.undo(&diary, id);
    let garble = async {
        while diary.removed().is_empty() {
            tokio::task::yield_now().await;
        }
        *diary.unreadable.lock().unwrap() = vec![entries[2].id];
        diary.hold.store(false, SeqCst);
    };
    let (undo, ()) = tokio::join!(undo, garble);
    assert_eq!(undo.unwrap().status, Status::UndoUnconfirmed);
    assert_eq!(journal.undo(&diary, id).await, Err(HIDDEN));

    // Once readable again, only the remaining entry is removed.
    diary.unreadable.lock().unwrap().clear();
    let undo = journal.undo(&diary, id).await.unwrap();
    assert_eq!(undo.status, Status::Undone);
    assert_eq!(diary.removed()[1..], [vec![entries[2].id]]);
}

#[tokio::test]
async fn a_missing_recipe_list_hides_own_recipes_but_not_products() {
    let diary = Fake::new();
    let (journal, id, entries) = applied_mix(&diary).await;
    diary.incomplete.store(true, SeqCst);
    assert_eq!(journal.undo(&diary, id).await, Err(HIDDEN));
    assert!(diary.removed().is_empty());

    let products = Uuid::new_v4();
    let receipt = journal.submit(&diary, products, &two()).await.unwrap();
    assert_eq!(receipt.status, Status::Applied);
    let undo = journal.undo(&diary, products).await.unwrap();
    assert_eq!(undo.status, Status::Undone);
    assert_eq!(diary.stored(), entries);
}

#[tokio::test]
async fn crash_between_reservation_and_sending_is_never_made_up_for() {
    let (_dir, path) = temp();
    let (diary, id, entries) = (Fake::new(), Uuid::new_v4(), mixed());
    let journal = Journal::open(&path).unwrap();
    assert_eq!(journal.reserve(id, &entries), Ok(true));
    drop(journal);

    let journal = Journal::open(&path).unwrap();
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
async fn crash_while_sending_or_undoing_a_mixed_meal_continues_after_restart() {
    for (landed, expected) in [(0, Status::Unconfirmed), (3, Status::Applied)] {
        let (_dir, path) = temp();
        let (diary, id, entries) = (Fake::new(), Uuid::new_v4(), mixed());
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
        diary.on_remove.lock().unwrap().effective = 1;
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
        assert_eq!((diary.adds(), diary.removed().len()), (1, 2));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn separate_connections_racing_write_a_mixed_meal_once() {
    let (_dir, path) = temp();
    let diary = std::sync::Arc::new(Fake::new());
    let (id, entries) = (Uuid::new_v4(), mixed());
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
    assert_eq!((diary.adds(), diary.stored().len()), (1, 3));
    let journal = Journal::open(&path).unwrap();
    let replay = journal.submit(&*diary, id, &entries).await.unwrap();
    assert_eq!(replay.status, Status::Applied);
}

/// Quick entries stay locked, but the journal can already hold them.
#[test]
fn the_journal_stores_quick_entries_without_another_upgrade() {
    let (_dir, path) = temp();
    let (id, entries) = (Uuid::new_v4(), vec![portions(1, 1.5, 1), cake()]);
    let journal = Journal::open(&path).unwrap();
    assert_eq!(journal.reserve(id, &entries), Ok(true));
    drop(journal);
    let journal = Journal::open(&path).unwrap();
    assert_eq!(journal.undo_entries(id).unwrap(), entries);
    assert_eq!(journal.reserve(id, &with_new_ids(&entries)), Ok(false));
}
