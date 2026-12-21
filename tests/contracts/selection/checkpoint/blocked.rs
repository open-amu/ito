//! Missing or corrupt evidence never grants a replacement writer.
//! A post-restore inventory cannot infer quiescence from an empty result.

use super::*;
use ito_ports::recovery::{ProfileInventory, RecoveryStore};

fn blocked(t: &Trial, error: WorkerError) {
    let before = t.snapshot();
    let next = Session {
        epoch: InstanceEpoch::new(t.host.session.epoch.get() + 1).expect("new epoch"),
        ..t.host.session
    };
    let driver = Observer::for_session(t, next);
    let id = t
        .host
        .store
        .next_execution(t.host.history)
        .expect("execution sequence");
    let counts = t.counts();
    assert_eq!(
        t.host
            .checkpoints(&driver)
            .restart(before.execution().task, next, &t.root),
        Err(error)
    );
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.counts(), counts);
    assert_eq!(driver.calls(), 0);
    assert_eq!(t.host.store.next_execution(t.host.history), Ok(id));
    assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn missing_and_corrupt_records_are_distinguishable_and_neither_can_transfer_the_claim() {
    let t = installed();
    blocked(
        &t,
        WorkerError::CheckpointMissing(t.snapshot().execution().task),
    );
    let driver = Observer::new(&t);
    t.host
        .checkpoints(&driver)
        .periodic(t.binding)
        .expect("flush");
    let db = rusqlite::Connection::open(t.db.path()).expect("simulate media damage");
    assert_eq!(
        db.execute("UPDATE checkpoints SET digest=zeroblob(32)", [])
            .expect("damage only copy"),
        1
    );
    blocked(&t, WorkerError::Storage(StoreFailure::Corrupt));
    assert_eq!(t.counts(), (1, 1, 1, 1));
}

#[test]
fn a_restored_epoch_without_the_original_writer_keeps_the_barrier_and_all_claims() {
    let mut t = installed();
    t.host
        .checkpoints(&Observer::new(&t))
        .periodic(t.binding)
        .expect("flush");
    let backup = Database::temporary();
    t.host.store.backup(&backup.path()).expect("backup");
    let original = t.host.history;
    t.host.close();
    t.host = backup.restore();
    t.client = t.host.client(1);
    t.db = backup;
    t.driver = Driver::new(t.host.session);
    let h = &t.host;
    assert_ne!(original, h.history);
    let before = h
        .store
        .recovery_watermark(h.history)
        .expect("barrier")
        .expect("closed");
    let empty = ProfileInventory {
        history: h.history,
        sessions: vec![t.binding.attempt.execution.session],
        writers: vec![],
    };
    assert_eq!(
        h.store.verify_inventory(h.history, before, empty),
        Ok(false)
    );
    assert_eq!(h.store.recovery_watermark(h.history), Ok(Some(before)));
    assert!(t.snapshot().is_frozen());
    blocked(&t, WorkerError::RecoveryRequired);
    assert_eq!(t.counts(), (1, 1, 1, 1));
}
