//! Weights and trainings share the journal, replay protection and undo with meals.
use super::*;

fn measurement(value: Value) -> Measurement {
    Measurement {
        id: Uuid::new_v4(),
        at: Date::new(2026, 1, 1).unwrap().at(7, 5, 9, 0),
        value,
    }
}

fn weight(kg: f64) -> Measurement {
    measurement(Value::Weight { kg })
}

fn training(name: &str, minutes: f64, kcal: f64) -> Measurement {
    measurement(Value::Training {
        name: name.into(),
        minutes,
        kcal,
    })
}

/// One of each kind. Both have a value that can lose its last digits.
fn both() -> [Measurement; 2] {
    [
        weight(80.1 + 0.2),
        training("Rowing", 30.1 + 0.2, 200.1 + 0.2),
    ]
}

/// The same request made again, with a new ID and later on that day.
fn again(own: &Measurement) -> Measurement {
    Measurement {
        id: Uuid::new_v4(),
        at: own.at.date().at(23, 59, 59, 0),
        value: own.value.clone(),
    }
}

fn measured(diary: &Fake) -> Vec<Measurement> {
    diary.measured.lock().unwrap().clone()
}

async fn submit(journal: &Journal, diary: &Fake, id: Uuid, own: &Measurement) -> Status {
    let receipt = journal.submit_measurement(diary, id, own).await.unwrap();
    assert_eq!(receipt.request_id, id);
    receipt.status
}

async fn undo(journal: &Journal, diary: &Fake, id: Uuid) -> Status {
    journal.undo(diary, id).await.unwrap().status
}

#[tokio::test]
async fn a_measurement_is_written_once_and_undone_once() {
    for own in both() {
        let (journal, diary, id) = (Journal::memory().unwrap(), Fake::new(), Uuid::new_v4());
        // Someone else measured the same at the same time.
        let foreign = Measurement {
            id: Uuid::new_v4(),
            ..own.clone()
        };
        *diary.measured.lock().unwrap() = vec![foreign.clone()];
        assert_eq!(submit(&journal, &diary, id, &own).await, Status::Applied);
        let known = journal.operation(id).unwrap();
        assert_eq!(known, Operation::Measurement(own.clone()));

        let replay = submit(&journal, &diary, id, &again(&own)).await;
        assert_eq!((replay, diary.adds()), (Status::Applied, 1));
        assert_eq!(measured(&diary), [foreign.clone(), own.clone()]);

        for _ in 0..2 {
            assert_eq!(undo(&journal, &diary, id).await, Status::Undone);
        }
        assert_eq!(measured(&diary), [foreign]);
        assert_eq!(diary.removed(), [vec![own.id]]);
        let late = submit(&journal, &diary, id, &own).await;
        assert_eq!((late, diary.adds()), (Status::Undone, 1));
    }
}

#[tokio::test]
async fn invalid_measurements_never_reach_the_diary() {
    let (journal, diary) = (Journal::memory().unwrap(), Fake::new());
    let mut precise = weight(80.0);
    precise.at = precise.at.date().at(7, 0, 0, 1);
    for bad in [
        precise,
        weight(19.9),
        weight(f64::NAN),
        training("Row\ning", 30.0, 1.0),
        training("Rowing", 0.0, 1.0),
        training("Rowing", 30.0, f64::INFINITY),
    ] {
        let id = Uuid::new_v4();
        let result = journal.submit_measurement(&diary, id, &bad).await;
        assert_eq!(result, Err(JournalError::InvalidRequest));
        assert_eq!(journal.operation(id), Err(JournalError::UnknownRequest));
    }
    assert_eq!(diary.adds(), 0);
}

#[tokio::test]
async fn other_values_dates_kinds_or_reused_ids_conflict() {
    let conflict = Err(JournalError::Conflict);
    let (journal, diary) = (Journal::memory().unwrap(), Fake::new());
    let [own, row] = both();
    let (weighed, trained) = (Uuid::new_v4(), Uuid::new_v4());
    submit(&journal, &diary, weighed, &own).await;
    submit(&journal, &diary, trained, &row).await;

    let mut moved = again(&own);
    moved.at = Date::new(2026, 1, 2).unwrap().at(7, 5, 9, 0);
    for (id, other) in [
        (weighed, weight(80.0)),
        (weighed, moved),
        (weighed, row.clone()),
        (trained, training("Row", 30.1 + 0.2, 200.1 + 0.2)),
        (trained, training("Rowing", 30.0, 200.1 + 0.2)),
        (trained, training("Rowing", 30.1 + 0.2, 0.0)),
        // Another request must not claim a known measurement.
        (Uuid::new_v4(), own),
    ] {
        let result = journal.submit_measurement(&diary, id, &other).await;
        assert_eq!(result, conflict, "{other:?}");
    }
    assert_eq!(diary.adds(), 2);
}

#[tokio::test]
async fn a_request_is_either_a_meal_or_a_measurement() {
    let conflict = Err(JournalError::Conflict);
    let (journal, diary) = (Journal::memory().unwrap(), Fake::new());
    let (meal, weighed) = (Uuid::new_v4(), Uuid::new_v4());
    let own = weight(80.0);
    journal.submit(&diary, meal, &two()).await.unwrap();
    submit(&journal, &diary, weighed, &own).await;

    let as_weight = journal.submit_measurement(&diary, meal, &own).await;
    assert_eq!(as_weight, conflict);
    assert_eq!(journal.submit(&diary, weighed, &two()).await, conflict);
    assert_eq!(journal.undo_entries(weighed), Err(JournalError::Conflict));
    assert_eq!(diary.adds(), 2);

    // Undo tells them apart by the ID alone.
    assert_eq!(undo(&journal, &diary, weighed).await, Status::Undone);
    assert_eq!((measured(&diary).len(), diary.stored().len()), (0, 2));
    assert_eq!(undo(&journal, &diary, meal).await, Status::Undone);
    assert!(diary.stored().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_meal_and_measurements_racing_for_one_id_write_once() {
    for _ in 0..5 {
        let (_dir, path) = temp();
        let diary = std::sync::Arc::new(Fake::new());
        let (id, own, entries) = (Uuid::new_v4(), weight(80.0), two());
        let start = std::sync::Arc::new(tokio::sync::Barrier::new(8));
        let tasks: Vec<_> = (0..8)
            .map(|n| {
                let (path, diary, start) = (path.clone(), diary.clone(), start.clone());
                let (own, entries) = (again(&own), with_new_ids(&entries));
                tokio::spawn(async move {
                    let journal = Journal::open(&path).unwrap();
                    start.wait().await;
                    if n % 2 == 0 {
                        journal.submit(&*diary, id, &entries).await
                    } else {
                        journal.submit_measurement(&*diary, id, &own).await
                    }
                })
            })
            .collect();
        let mut conflicts = 0;
        for task in tasks {
            match task.await.unwrap() {
                Ok(_) => {}
                Err(error) => {
                    assert_eq!(error, JournalError::Conflict);
                    conflicts += 1;
                }
            }
        }
        assert_eq!((diary.adds(), conflicts), (1, 4));
        let written = (diary.stored().len(), measured(&diary).len());
        assert!([(2, 0), (0, 1)].contains(&written), "{written:?}");
    }
}

#[tokio::test]
async fn timeouts_and_refusals_are_reconciled_by_reading() {
    for own in both() {
        for (landed, error, expected) in [
            (1, DiaryError::Unavailable, Status::Applied),
            (0, DiaryError::Unavailable, Status::Unconfirmed),
            (0, DiaryError::InvalidResponse, Status::Unconfirmed),
            (1, DiaryError::RejectedStatus(422), Status::Applied),
            (0, DiaryError::RejectedStatus(422), Status::Rejected),
            (0, DiaryError::Authentication, Status::Rejected),
        ] {
            let journal = Journal::memory().unwrap();
            let (diary, id) = (Fake::failing_add(landed, error), Uuid::new_v4());
            for _ in 0..2 {
                let status = submit(&journal, &diary, id, &own).await;
                assert_eq!(status, expected, "{landed} {error}");
            }
            if landed == 0 {
                assert_eq!(undo(&journal, &diary, id).await, expected);
                assert!(diary.removed().is_empty());
            }
            // The delayed write arrives after all.
            *diary.measured.lock().unwrap() = vec![own.clone()];
            let late = submit(&journal, &diary, id, &own).await;
            assert_eq!((late, diary.adds()), (Status::Applied, 1));
        }
    }
}

#[tokio::test]
async fn a_successful_reply_without_a_row_is_unconfirmed() {
    let (journal, diary) = (Journal::memory().unwrap(), Fake::new());
    diary.on_add.lock().unwrap().effective = 0;
    let status = submit(&journal, &diary, Uuid::new_v4(), &weight(80.0)).await;
    assert_eq!(status, Status::Unconfirmed);
}

#[tokio::test]
async fn failed_reads_leave_the_write_unconfirmed_and_prevent_undo() {
    for own in both() {
        let (journal, diary, id) = (Journal::memory().unwrap(), Fake::new(), Uuid::new_v4());
        *diary.read_error.lock().unwrap() = Some(DiaryError::Unavailable);
        for _ in 0..2 {
            let blind = submit(&journal, &diary, id, &own).await;
            assert_eq!(blind, Status::Unconfirmed);
        }
        let blind = journal.undo(&diary, id).await;
        let error = JournalError::Diary(DiaryError::Unavailable);
        assert_eq!(blind, Err(error));
        assert!(diary.removed().is_empty());

        *diary.read_error.lock().unwrap() = None;
        let seen = submit(&journal, &diary, id, &own).await;
        assert_eq!((seen, diary.adds()), (Status::Applied, 1));
    }
}

#[tokio::test]
async fn a_changed_measurement_is_neither_applied_nor_removed() {
    let changed = Err(JournalError::EntryChanged);
    let [weighed, trained] = both();
    let mut late_weight = weighed.clone();
    late_weight.at = weighed.at.date().at(7, 5, 10, 0);
    let mut late_training = trained.clone();
    late_training.at = late_weight.at;
    for (own, now) in [
        (&weighed, late_weight),
        (&weighed, weight(80.0)),
        (&weighed, weight(80.30000001)),
        (&trained, late_training),
        (&trained, training("rowing", 30.1 + 0.2, 200.1 + 0.2)),
        (&trained, training("Rowing", 31.0, 200.1 + 0.2)),
        (&trained, training("Rowing", 30.1 + 0.2, 0.0)),
    ] {
        // Once seen before the change, and once never seen unchanged.
        for seen in [true, false] {
            let (journal, diary, id) = (Journal::memory().unwrap(), Fake::new(), Uuid::new_v4());
            *diary.read_error.lock().unwrap() = (!seen).then_some(DiaryError::Unavailable);
            submit(&journal, &diary, id, own).await;
            *diary.read_error.lock().unwrap() = None;
            diary.measured.lock().unwrap()[0] = Measurement {
                id: own.id,
                ..now.clone()
            };
            assert_eq!(journal.undo(&diary, id).await, changed, "{now:?}");
            if !seen {
                let replay = journal.submit_measurement(&diary, id, own).await;
                assert_eq!(replay, changed, "{now:?}");
            }
            assert_eq!((diary.adds(), diary.removed().len()), (1, 0));
            assert_eq!(measured(&diary).len(), 1);
        }
    }
}

#[tokio::test]
async fn lost_last_digits_are_not_a_change() {
    for (own, now) in both().into_iter().zip([
        Value::Weight { kg: 80.3 },
        Value::Training {
            name: "Rowing".into(),
            minutes: 30.3,
            kcal: 200.3,
        },
    ]) {
        let (journal, diary, id) = (Journal::memory().unwrap(), Fake::new(), Uuid::new_v4());
        submit(&journal, &diary, id, &own).await;
        diary.measured.lock().unwrap()[0].value = now;
        assert_eq!(undo(&journal, &diary, id).await, Status::Undone);
    }
}

/// The diary reports the ID of an own row that is unreadable or has become another type.
#[tokio::test]
async fn an_unreadable_own_row_is_never_absent_but_rows_of_others_block_nothing() {
    let hidden = Err(JournalError::Diary(DiaryError::InvalidResponse));
    for own in both() {
        let (journal, diary, id) = (Journal::memory().unwrap(), Fake::new(), Uuid::new_v4());
        *diary.unreadable.lock().unwrap() = vec![own.id];
        let blind = submit(&journal, &diary, id, &own).await;
        assert_eq!(blind, Status::Unconfirmed);
        assert_eq!(journal.undo(&diary, id).await, hidden);

        *diary.unreadable.lock().unwrap() = vec![Uuid::new_v4()];
        assert_eq!(submit(&journal, &diary, id, &own).await, Status::Applied);
        *diary.unreadable.lock().unwrap() = vec![own.id];
        assert_eq!(journal.undo(&diary, id).await, hidden);
        assert!(diary.removed().is_empty());
        *diary.unreadable.lock().unwrap() = vec![Uuid::new_v4()];
        assert_eq!(undo(&journal, &diary, id).await, Status::Undone);
        assert!(measured(&diary).is_empty());
    }
}

#[tokio::test]
async fn a_measurement_moved_to_another_date_is_never_reported_as_undone() {
    let (journal, diary, id) = (Journal::memory().unwrap(), Fake::new(), Uuid::new_v4());
    submit(&journal, &diary, id, &weight(80.0)).await;
    diary.measured.lock().unwrap()[0].at = Date::new(2026, 1, 2).unwrap().at(7, 5, 9, 0);
    let status = undo(&journal, &diary, id).await;
    assert_eq!(status, Status::UndoUnconfirmed);
    assert!(diary.removed().is_empty());
}

#[tokio::test]
async fn an_undo_timeout_is_reconciled_by_reading() {
    for own in both() {
        for (effective, expected) in [(1, Status::Undone), (0, Status::UndoUnconfirmed)] {
            let (journal, diary, id) = (Journal::memory().unwrap(), Fake::new(), Uuid::new_v4());
            submit(&journal, &diary, id, &own).await;
            *diary.on_remove.lock().unwrap() = Script {
                effective,
                result: Err(DiaryError::Unavailable),
            };
            assert_eq!(undo(&journal, &diary, id).await, expected);
            *diary.on_remove.lock().unwrap() = OK;
            assert_eq!(undo(&journal, &diary, id).await, Status::Undone);
            assert_eq!(diary.removed().len(), 2 - effective);
            assert!(measured(&diary).is_empty());
        }
    }
}

#[tokio::test]
async fn a_crash_before_sending_is_never_made_up_for() {
    for own in both() {
        let (_dir, path) = temp();
        let (diary, id) = (Fake::new(), Uuid::new_v4());
        let journal = Journal::open(&path).unwrap();
        assert_eq!(journal.reserve_measurement(id, &own), Ok(true));
        drop(journal);
        let at: String = Connection::open(&path)
            .unwrap()
            .query_row(
                "SELECT at FROM measurements WHERE request_id = ?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(at, "2026-01-01 07:05:09");

        let journal = Journal::open(&path).unwrap();
        let known = journal.operation(id).unwrap();
        assert_eq!(known, Operation::Measurement(own.clone()));
        for _ in 0..2 {
            let replay = submit(&journal, &diary, id, &again(&own)).await;
            assert_eq!(replay, Status::Unconfirmed);
        }
        assert_eq!(undo(&journal, &diary, id).await, Status::Unconfirmed);
        assert_eq!((diary.adds(), diary.removed().len()), (0, 0));
    }
}

#[tokio::test]
async fn a_crash_while_sending_or_undoing_continues_after_restart() {
    for own in both() {
        for (landed, removed, expected) in [
            (0, 0, Status::Unconfirmed),
            (1, 0, Status::Applied),
            (1, 1, Status::Applied),
        ] {
            let (_dir, path) = temp();
            let (diary, id) = (Fake::new(), Uuid::new_v4());
            diary.on_add.lock().unwrap().effective = landed;
            diary.hold.store(true, SeqCst);
            let journal = Journal::open(&path).unwrap();
            let write = journal.submit_measurement(&diary, id, &own);
            let write = tokio::time::timeout(Duration::from_millis(50), write).await;
            assert!(write.is_err());
            drop(journal);

            let journal = Journal::open(&path).unwrap();
            let replay = submit(&journal, &diary, id, &again(&own)).await;
            assert_eq!((replay, diary.adds()), (expected, 1));
            if landed == 0 {
                continue;
            }
            diary.on_remove.lock().unwrap().effective = removed;
            let crashed = journal.undo(&diary, id);
            let crashed = tokio::time::timeout(Duration::from_millis(50), crashed).await;
            assert!(crashed.is_err());
            drop(journal);

            diary.hold.store(false, SeqCst);
            *diary.on_remove.lock().unwrap() = OK;
            let journal = Journal::open(&path).unwrap();
            let replay = submit(&journal, &diary, id, &own).await;
            assert_eq!(replay, Status::UndoUnconfirmed);
            assert_eq!(undo(&journal, &diary, id).await, Status::Undone);
            assert!(measured(&diary).is_empty());
            assert_eq!((diary.adds(), diary.removed().len()), (1, 2 - removed));
        }
    }
}
