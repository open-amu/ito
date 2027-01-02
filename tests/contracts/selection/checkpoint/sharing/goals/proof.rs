//! A stop belongs to the same transaction as the first sufficient seal.
//! Neither a lost send reply nor event expiry can destroy that evidence.

use super::*;
use ito_domain::{
    SharingCondition::{ActiveMillis, UploadedBytes},
    SharingEnd,
};
use ito_ports::{sharing::SharingStatus, watch::Retention};
use ito_runtime::{Periodic, Watch};
use ito_sqlite::{OpenMode, SqliteStore, StoreError};
use rusqlite::{Connection, config::DbConfig};

fn status(t: &Trial) -> SharingStatus {
    t.host
        .store
        .sharing_status(t.host.history, &t.snapshot())
        .expect("current sharing")
}

fn deny_stop(t: &Trial) -> Connection {
    let db = Connection::open(t.db.path()).expect("fault injection");
    db.execute_batch(
        "CREATE TRIGGER deny_stop AFTER UPDATE OF stop_seq ON sharing_intents
         WHEN OLD.stop_seq IS NULL AND NEW.stop_seq IS NOT NULL
         BEGIN SELECT RAISE(ABORT,'stop write failed'); END;",
    )
    .expect("interrupt after recording the first stop");
    db
}

#[test]
fn both_thresholds_are_required_and_only_the_committed_retry_can_send_a_stop() {
    for (bytes, ms) in [(20, 29), (19, 30)] {
        let t = installed();
        let goal = SharingGoal::all(&[UploadedBytes(20), ActiveMillis(30)]).expect("thresholds");
        configure(&t, 3, &DuringDownload(goal));
        let d = Observer::new(&t);
        d.sharing.verified.set(Some([false, true, false]));
        let b = t.binding;
        let h = &t.host;
        let clock = Clock::default();
        let worker = Checkpoints::new(h.store.as_ref(), h.history, &d, &h.scheduler, &clock);
        clock.set(30);
        d.sharing.uploaded.set(bytes);
        d.sharing.active_ms.set(ms);
        assert_eq!(worker.drive_sharing(b), Ok(Active));
        let granted = t.snapshot();
        let prior = status(&t);
        let grant = prior.latest.expect("first grant");
        assert!(grant.enabled());
        assert_eq!(prior.reached, None);
        let saved = h
            .store
            .checkpoint(h.history, &granted)
            .expect("checkpoint")
            .expect("grant");
        assert_eq!(saved.stats().uploaded_bytes(), bytes);
        assert_eq!(saved.stats().active_ms(), ms);
        let mut totals = t.db.totals();
        let db = deny_stop(&t);
        clock.set(31);
        d.sharing.uploaded.set(20);
        d.sharing.active_ms.set(30);
        assert_eq!(
            worker.drive_sharing(b),
            Err(WorkerError::Storage(StoreFailure::Unavailable))
        );
        assert!(!d.sharing.gate.get());
        assert_eq!(d.sharing.sends.borrow().as_slice(), [grant]);
        assert_eq!(t.snapshot(), granted);
        assert_eq!(t.db.totals(), totals);
        assert_eq!(t.counts(), (1, 1, 1, 1));
        assert_eq!(events(&t), ["sharing_enable"]);
        assert_eq!(status(&t), prior);
        assert_eq!(h.store.checkpoint(h.history, &granted), Ok(Some(saved)));
        assert_eq!(h.scheduler.usage(), Ok(Capacity::default()));

        db.execute_batch("DROP TRIGGER deny_stop").expect("retry");
        d.sharing.reply.set(Some(Err(StoreFailure::OutcomeUnknown)));
        assert_eq!(
            worker.drive_sharing(b),
            Err(WorkerError::Storage(StoreFailure::OutcomeUnknown))
        );
        let closed = t.snapshot();
        let stopped = status(&t);
        let stop = stopped.latest.expect("retained stop");
        assert_eq!(stopped.reached, Some(SharingEnd::AllReached));
        assert!(!stop.enabled());
        assert_eq!(stop.serial().get(), grant.serial().get() + 1);
        assert_eq!(closed.revision().get(), granted.revision().get() + 1);
        assert_eq!(closed.control_version(), granted.control_version());
        let saved = h
            .store
            .checkpoint(h.history, &closed)
            .expect("checkpoint")
            .expect("stop");
        assert_eq!(saved.stats().uploaded_bytes(), 20);
        assert_eq!(saved.stats().active_ms(), 30);
        assert_eq!(worker.drive_sharing(b), Ok(Stopped));
        assert_eq!(d.sharing.inspections.get(), 1);
        assert!(!d.sharing.gate.get());
        assert_eq!(d.sharing.sends.borrow().as_slice(), [grant, stop]);
        assert_eq!(t.snapshot(), closed);
        assert_eq!(status(&t), stopped);
        totals.events += 1;
        assert_eq!(t.db.totals(), totals);
        assert_eq!(events(&t), ["sharing_enable", "sharing_disable"]);
        assert_eq!(t.counts(), (1, 1, 1, 1));
        assert_eq!(h.scheduler.usage(), Ok(Capacity::default()));
    }
}

#[test]
fn a_failed_periodic_stop_retries_the_whole_seal_and_keeps_its_revision_after_disable() {
    let t = installed();
    let metric = ActiveMillis(30);
    configure(
        &t,
        3,
        &DuringDownload(SharingGoal::any(&[metric]).expect("threshold")),
    );
    let d = Observer::new(&t);
    d.sharing.verified.set(Some([false, true, false]));
    let h = &t.host;
    let clock = Clock::default();
    let worker = Checkpoints::new(h.store.as_ref(), h.history, &d, &h.scheduler, &clock);
    let b = t.binding;
    assert_eq!(worker.drive_sharing(b), Ok(Active));
    let grant = latest(&t).expect("grant");
    let before = t.snapshot();
    let saved = h
        .store
        .checkpoint(h.history, &before)
        .expect("old checkpoint");
    let mut totals = t.db.totals();
    let db = deny_stop(&t);
    d.sharing.active_ms.set(30);
    clock.set(30);
    assert_eq!(
        worker.periodic(b),
        Err(WorkerError::Storage(StoreFailure::Unavailable))
    );
    assert_eq!(status(&t).reached, None);
    assert_eq!(latest(&t), Some(grant));
    assert_eq!(h.store.checkpoint(h.history, &before), Ok(saved));
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.db.totals(), totals);
    assert_eq!(d.sharing.sends.borrow().as_slice(), [grant]);
    db.execute_batch("DROP TRIGGER deny_stop").expect("retry");
    assert_eq!(
        worker.periodic(b),
        Ok(Periodic::Deferred(Duration::from_secs(1)))
    );
    clock.set(1_030);
    let Periodic::Captured(retry) = worker.periodic(b).expect("save retry") else {
        panic!("due");
    };
    let sealed = t.snapshot();
    assert_eq!(sealed.revision().get(), before.revision().get() + 1);
    assert_eq!(retry.serial().get(), grant.serial().get() + 1);
    assert_eq!(retry.stats().active_ms(), 30);
    assert_eq!(status(&t).reached, Some(SharingEnd::Reached(metric)));
    assert_eq!(latest(&t), Some(grant));
    assert_eq!(worker.drive_sharing(b), Ok(Stopped));
    assert!(!d.sharing.gate.get());
    assert_eq!(d.sharing.sends.borrow().len(), 2);
    assert_eq!(t.snapshot().revision().get(), sealed.revision().get() + 1);
    let first: (u64, String) = db
        .query_row(
            "SELECT stop_revision,kind FROM sharing_intents JOIN events ON seq=stop_seq
         WHERE stop_revision=revision",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("exact first checkpoint event");
    assert_eq!(first, (sealed.revision().get(), "checkpoint".to_owned()));
    totals.events += 2;
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.counts(), (1, 1, 1, 1));
    assert_eq!(h.scheduler.usage(), Ok(Capacity::default()));
}

fn pruned() -> (Trial, Request) {
    let mut t = installed();
    let goal = SharingGoal::any(&[UploadedBytes(20), ActiveMillis(30)]).expect("alternatives");
    let mut request = t.request(3);
    request.command = Command::ConfigureTask(ConfigureTask {
        task: t.binding.attempt.execution.task,
        expected: t.snapshot().control_version(),
        request: request.command.id(),
        setting: ito_ports::acceptance::TaskSetting::Sharing(SharingIntent::new(&DuringDownload(
            goal,
        ))),
    });
    let receipt = t.host.service.submit(request.clone()).expect("configure");
    let d = Observer::new(&t);
    d.sharing.verified.set(Some([false, true, false]));
    let h = &t.host;
    let clock = Clock::default();
    let worker = Checkpoints::new(h.store.as_ref(), h.history, &d, &h.scheduler, &clock);
    assert_eq!(worker.drive_sharing(t.binding), Ok(Active));
    clock.set(30);
    d.sharing.uploaded.set(20);
    d.sharing.active_ms.set(29);
    assert_eq!(worker.drive_sharing(t.binding), Ok(Stopped));
    let closed = t.snapshot();
    let stopped = status(&t);
    assert_eq!(
        stopped.reached,
        Some(SharingEnd::Reached(UploadedBytes(20)))
    );
    assert!(!stopped.latest.expect("stop").enabled());
    let retention = Retention {
        seconds: 0,
        bytes: 0,
    };
    let cursor = Watch::new(h.store.as_ref())
        .prune(h.history, retention)
        .expect("expire log");
    let seq: u64 =
        t.db.reader()
            .query_row(
                "SELECT stop_seq FROM sharing_intents WHERE stop_reason='bytes'",
                [],
                |row| row.get(0),
            )
            .expect("retained reason");
    assert_eq!(cursor.retained_after, seq);
    assert_eq!(t.db.totals().events, 0);
    t.host.close();
    t.host = t.db.reopen();
    let totals = t.db.totals();
    assert_eq!(t.host.service.submit(request.clone()), Ok(receipt));
    assert_eq!(t.db.totals(), totals);
    assert_eq!(t.snapshot(), closed);
    assert_eq!(status(&t), stopped);
    (t, request)
}

#[test]
fn after_pruning_neither_clearing_the_stop_nor_substituting_another_valid_term_can_grant_uploads() {
    for substitution in [
        "UPDATE sharing_intents SET stop_seq=NULL,stop_revision=NULL,stop_reason=NULL",
        "UPDATE sharing_intents SET stop_reason='active'",
        "UPDATE sharing_intents SET stop_seq=stop_seq-1,stop_revision=stop_revision-1",
    ] {
        let (t, request) = pruned();
        let before = t.snapshot();
        let totals = t.db.totals();
        let db = Connection::open(t.db.path()).expect("fixture");
        let error = db.execute(substitution, []).expect_err("protected stop");
        assert_eq!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation)
        );
        assert_eq!(
            status(&t).reached,
            Some(SharingEnd::Reached(UploadedBytes(20)))
        );
        // Leave the schema intact. Damage just the retained fields on a
        // separate connection, after the matching event has expired.
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
            .expect("fixture only");
        assert_eq!(db.execute(substitution, []).expect("simulated damage"), 1);
        drop(db);
        assert_eq!(
            t.host.service.submit(request),
            Err(StoreFailure::Corrupt.into())
        );
        let d = Observer::new(&t);
        d.sharing.verified.set(Some([false, true, false]));
        let worker = t.host.checkpoints(&d);
        assert_eq!(
            worker.sharing_policy(t.binding),
            Err(WorkerError::Storage(StoreFailure::Corrupt))
        );
        assert_eq!(
            worker.drive_sharing(t.binding),
            Err(WorkerError::Storage(StoreFailure::Corrupt))
        );
        assert_eq!(d.calls(), 0);
        assert_eq!(d.sharing.inhibited.get(), 1);
        assert_eq!(d.sharing.inspections.get(), 0);
        assert!(d.sharing.sends.borrow().is_empty());
        assert_eq!(t.snapshot(), before);
        assert_eq!(t.db.totals(), totals);
        assert_eq!(t.counts(), (1, 1, 1, 1));
        assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
        let mode = OpenMode::Existing {
            profile: t.host.history.profile,
            epoch: t.host.history.epoch,
        };
        t.host.close();
        assert!(matches!(
            SqliteStore::open(&t.db.path(), mode, ito_runtime::SystemClock),
            Err(StoreError::Corrupt)
        ));
        assert_eq!(t.db.totals(), totals);
    }
}
