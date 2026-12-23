use super::*;
use butler_core::water::Change;

fn addition() -> Change {
    let at = Date::new(2026, 1, 14).unwrap().at(8, 9, 10, 0);
    Change::add(at, 0, 250).unwrap()
}

fn restore() -> Change {
    let now = addition().at.date().tomorrow().unwrap().at(7, 8, 9, 0);
    addition().restore(now).unwrap()
}

async fn replay(journal: &Journal, diary: &Fake, id: Uuid) -> Status {
    journal.reconcile(diary, id).await.unwrap().status
}

/// With hold set, the first pending point is inside set_water, just after the POST.
async fn poll_until_post(write: impl Future<Output = Result<Receipt, JournalError>>) {
    tokio::select! {
        biased;
        result = write => panic!("write returned early: {result:?}"),
        _ = tokio::task::yield_now() => {}
    }
}

#[tokio::test]
async fn only_the_proposed_total_confirms_a_timeout_or_a_successful_response() {
    for result in [Ok(()), Err(DiaryError::Unavailable)] {
        for effective in [0, 1] {
            let (_dir, path) = temp();
            let id = Uuid::new_v4();
            let diary = Fake::new();
            *diary.on_add.lock().unwrap() = Script { effective, result };
            let journal = Journal::open(&path).unwrap();
            let receipt = journal.submit_water(&diary, id, addition()).await.unwrap();
            let expected = if effective == 1 {
                Status::Applied
            } else {
                Status::Unconfirmed
            };
            assert_eq!(receipt.status, expected);
            drop(journal);
            let journal = Journal::open(&path).unwrap();
            assert_eq!(replay(&journal, &diary, id).await, expected);
            if effective == 0 {
                *diary.water.lock().unwrap() = 275;
                assert_eq!(replay(&journal, &diary, id).await, Status::Unconfirmed);
                assert_eq!(
                    journal
                        .undo_water(&diary, id, restore())
                        .await
                        .unwrap()
                        .status,
                    Status::Unconfirmed
                );
                *diary.water.lock().unwrap() = 250;
            }
            assert_eq!(
                journal
                    .submit_water(&diary, id, addition())
                    .await
                    .unwrap()
                    .status,
                Status::Applied
            );
            assert_eq!(*diary.water_posts.lock().unwrap(), [(addition().at, 250)]);
        }
    }
}

#[tokio::test]
async fn a_crash_before_send_or_a_definitive_rejection_never_authorizes_undo() {
    for rejected in [false, true] {
        let (_dir, path) = temp();
        let id = Uuid::new_v4();
        let journal = Journal::open(&path).unwrap();
        let diary = Fake::failing_add(0, DiaryError::RejectedStatus(403));
        let expected = if rejected {
            diary.hold.store(true, SeqCst);
            let write = journal.submit_water(&diary, id, addition());
            tokio::pin!(write);
            poll_until_post(&mut write).await;
            *diary.water.lock().unwrap() = 250;
            assert_eq!(replay(&journal, &diary, id).await, Status::Unconfirmed);
            diary.hold.store(false, SeqCst);
            assert_eq!(write.await.unwrap().status, Status::Rejected);
            Status::Rejected
        } else {
            journal.reserve_water(id, addition()).unwrap();
            Status::Unconfirmed
        };
        drop(journal);
        let journal = Journal::open(&path).unwrap();
        for ml in [0, 250] {
            *diary.water.lock().unwrap() = ml;
            assert_eq!(replay(&journal, &diary, id).await, expected);
            assert_eq!(
                journal
                    .undo_water(&diary, id, restore())
                    .await
                    .unwrap()
                    .status,
                expected
            );
            assert_eq!(*diary.water.lock().unwrap(), ml);
        }
        assert_eq!(
            diary.water_posts.lock().unwrap().len(),
            usize::from(rejected)
        );
    }
}

#[tokio::test]
async fn uncertain_undo_and_crash_during_undo_never_repeat_even_after_restart() {
    for crash in [false, true] {
        for effective in [0, 1] {
            let (_dir, path) = temp();
            let id = Uuid::new_v4();
            let diary = Fake::new();
            let journal = Journal::open(&path).unwrap();
            journal.submit_water(&diary, id, addition()).await.unwrap();
            *diary.on_add.lock().unwrap() = Script {
                effective,
                result: Err(DiaryError::Unavailable),
            };
            diary.hold.store(crash, SeqCst);
            let expected = if !crash && effective == 1 {
                Status::Undone
            } else {
                Status::UndoUnconfirmed
            };
            let undo = journal.undo_water(&diary, id, restore());
            if crash {
                poll_until_post(undo).await;
            } else {
                assert_eq!(undo.await.unwrap().status, expected);
            }
            drop(journal);
            let journal = Journal::open(&path).unwrap();
            diary.hold.store(false, SeqCst);
            *diary.water.lock().unwrap() = 250;
            *diary.on_add.lock().unwrap() = OK;
            assert_eq!(replay(&journal, &diary, id).await, expected);
            assert_eq!(
                journal
                    .undo_water(&diary, id, restore())
                    .await
                    .unwrap()
                    .status,
                expected
            );
            assert_eq!(
                *diary.water_posts.lock().unwrap(),
                [(addition().at, 250), (restore().at, 0)]
            );
            let fresh = Change::add(addition().at, 250, 10).unwrap();
            let next = journal
                .submit_water(&diary, Uuid::new_v4(), fresh)
                .await
                .unwrap();
            assert_eq!(next.status, Status::Applied);
        }
    }
}

#[tokio::test]
async fn parallel_journals_exclude_overlapping_writes_and_release_on_cancellation() {
    let (_dir, path) = temp();
    let (a, b) = (Journal::open(&path).unwrap(), Journal::open(&path).unwrap());
    let diary = Fake::new();
    let first = Uuid::new_v4();
    diary.hold.store(true, SeqCst);
    {
        let write = a.submit_water(&diary, first, addition());
        tokio::pin!(write);
        poll_until_post(&mut write).await;
        assert_eq!(replay(&b, &diary, first).await, Status::Unconfirmed);
        let next = Change::add(addition().at, 250, 10).unwrap();
        for journal in [&a, &b] {
            assert_eq!(
                journal.submit_water(&diary, Uuid::new_v4(), next).await,
                Err(JournalError::WaterBusy)
            );
        }
    }
    diary.hold.store(false, SeqCst);
    assert_eq!(
        b.submit_water(&diary, Uuid::new_v4(), addition()).await,
        Err(JournalError::WaterChanged)
    );
    assert_eq!(diary.water_posts.lock().unwrap().len(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let lock = std::fs::metadata(path.with_added_extension("water-lock")).unwrap();
        assert_eq!(lock.len(), 0);
        assert_eq!(lock.permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn a_later_addition_cannot_confirm_an_earlier_timeout() {
    let journal = Journal::memory().unwrap();
    let diary = Fake::failing_add(0, DiaryError::Unavailable);
    let id = Uuid::new_v4();
    journal.submit_water(&diary, id, addition()).await.unwrap();
    *diary.on_add.lock().unwrap() = OK;
    let new = journal
        .submit_water(&diary, Uuid::new_v4(), addition())
        .await
        .unwrap();
    assert_eq!(new.status, Status::Applied);
    assert_eq!(replay(&journal, &diary, id).await, Status::Unconfirmed);
    assert_eq!(
        journal
            .undo_water(&diary, id, restore())
            .await
            .unwrap()
            .status,
        Status::Unconfirmed
    );
    assert_eq!(diary.water_posts.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn rejected_water_is_read_back_once_but_never_owned() {
    for (app_total, expected) in [
        (0, Status::Rejected),
        (250, Status::Rejected),
        (300, Status::Unconfirmed),
    ] {
        let journal = Journal::memory().unwrap();
        let diary = Fake::failing_add(0, DiaryError::Rejected);
        let id = Uuid::new_v4();
        diary.hold.store(true, SeqCst);
        let write = journal.submit_water(&diary, id, addition());
        tokio::pin!(write);
        poll_until_post(&mut write).await;
        *diary.water.lock().unwrap() = app_total;
        diary.hold.store(false, SeqCst);
        let receipt = write.await.unwrap();
        assert_eq!(*diary.water_reads.lock().unwrap(), 2);
        assert_eq!(receipt.status, expected);
        *diary.water.lock().unwrap() = 250;
        assert_eq!(replay(&journal, &diary, id).await, expected);
        assert_eq!(
            journal
                .undo_water(&diary, id, restore())
                .await
                .unwrap()
                .status,
            expected
        );
        assert_eq!(diary.water_posts.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn rejected_water_undo_does_not_claim_a_matching_app_change() {
    let journal = Journal::memory().unwrap();
    let diary = Fake::new();
    let id = Uuid::new_v4();
    journal.submit_water(&diary, id, addition()).await.unwrap();
    // Simulate the app reaching the target while the server rejects the POST.
    diary.on_add.lock().unwrap().result = Err(DiaryError::RejectedStatus(400));
    let receipt = journal.undo_water(&diary, id, restore()).await.unwrap();
    assert_eq!(receipt.status, Status::UndoUnconfirmed);
    assert_eq!(*diary.water_reads.lock().unwrap(), 4);
}

#[tokio::test]
async fn read_failure_after_each_post_does_not_repeat_the_write_after_restart() {
    let (_dir, path) = temp();
    let diary = Fake::new();
    let id = Uuid::new_v4();
    {
        let journal = Journal::open(&path).unwrap();
        diary.hold.store(true, SeqCst);
        let write = journal.submit_water(&diary, id, addition());
        tokio::pin!(write);
        poll_until_post(&mut write).await;
        assert_eq!(*diary.water_posts.lock().unwrap(), [(addition().at, 250)]);
        *diary.read_error.lock().unwrap() = Some(DiaryError::Unavailable);
        diary.hold.store(false, SeqCst);
        assert_eq!(write.await.unwrap().status, Status::Unconfirmed);
        assert_eq!(*diary.water_reads.lock().unwrap(), 2);
    }
    {
        let journal = Journal::open(&path).unwrap();
        assert_eq!(replay(&journal, &diary, id).await, Status::Unconfirmed);
        *diary.read_error.lock().unwrap() = None;
        assert_eq!(replay(&journal, &diary, id).await, Status::Applied);
        assert_eq!(*diary.water_reads.lock().unwrap(), 4);
        assert_eq!(diary.water_posts.lock().unwrap().len(), 1);
        diary.hold.store(true, SeqCst);
        let undo = journal.undo_water(&diary, id, restore());
        tokio::pin!(undo);
        poll_until_post(&mut undo).await;
        assert_eq!(
            *diary.water_posts.lock().unwrap(),
            [(addition().at, 250), (restore().at, 0)]
        );
        *diary.read_error.lock().unwrap() = Some(DiaryError::InvalidResponse);
        diary.hold.store(false, SeqCst);
        assert_eq!(undo.await.unwrap().status, Status::UndoUnconfirmed);
        assert_eq!(*diary.water_reads.lock().unwrap(), 6);
    }
    let journal = Journal::open(&path).unwrap();
    *diary.read_error.lock().unwrap() = None;
    *diary.water.lock().unwrap() = 250;
    assert_eq!(replay(&journal, &diary, id).await, Status::UndoUnconfirmed);
    assert_eq!(
        journal
            .undo_water(&diary, id, restore())
            .await
            .unwrap()
            .status,
        Status::UndoUnconfirmed
    );
    assert_eq!(diary.water_posts.lock().unwrap().len(), 2);
    assert_eq!(*diary.water.lock().unwrap(), 250);
}
