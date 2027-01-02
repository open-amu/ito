//! Supply entire pieces to a real local writer. A fresh native picker
//! must find exactly the damaged piece missing before allowing repair.

use super::*;
use ito_domain::{Completion, InstanceEpoch, Session};
use ito_ports::sources::MetainfoStore;
use ito_runtime::Retirements;

pub(super) fn write(t: &Trial, index: u32, bytes: &[u8]) {
    t.driver
        .submit_piece(&t.snapshot(), index, bytes.to_vec())
        .expect("write");
    assert_eq!(t.settle().piece, PieceState::Idle);
    assert_eq!(t.driver.have(t.binding, index), Ok(true));
}

pub(super) fn retire(t: &Trial) {
    let task = t.snapshot();
    let old = task.execution().session;
    let successor = Session {
        epoch: InstanceEpoch::new(old.epoch.get() + 1).expect("new session"),
        ..old
    };
    let mut worker = Retirements::from_checkpoints(t.host.checkpoints(&t.driver));
    let next = wait(
        || match worker.retire(task.execution().task, successor, &t.root) {
            Err(WorkerError::Storage(StoreFailure::Busy)) => None,
            result => Some(result.expect("final seal and retirement")),
        },
    );
    assert_eq!(t.driver.pump(t.binding), Err(DriverError::Closed));
    let ready = t.snapshot();
    assert_eq!(ready.execution(), next);
    assert_eq!(ready.writers().bindings().count(), 0);
    assert!(ready.needs_full_recheck());
    assert!(ready.completion().expect("sealed choice").wanted_complete());
}

pub(super) fn replace(mut t: Trial, piece: u32, bytes: &[u8]) -> Trial {
    let damaged = t.snapshot();
    let id = damaged.execution().task;
    assert_eq!(damaged.completion(), None);
    assert_eq!(damaged.direct_playback(), None);
    let totals = t.db.totals();
    t.driver.close().expect("join old session");
    t.host.close();
    t.host = t.db.reopen();
    assert_eq!(t.host.snapshot(t.client.scope, id), damaged);
    assert_eq!(t.db.totals(), totals);
    let info = t
        .host
        .store
        .load_metainfo(t.client.scope, id)
        .expect("envelope")
        .expect("admitted");
    t.driver = register(&t.host, &damaged, info.bytes(), 64);
    let (binding, manifest) = dispatch(&t.host, &t.driver, &t.root, t.client, id);
    assert_eq!(manifest, t.manifest);
    assert_ne!(binding.id, t.binding.id);
    assert_eq!(binding.attempt.execution, damaged.execution());
    t.binding = binding;
    assert_eq!(t.drive(), Progress::Applied);
    assert_eq!(
        t.host.controls(&t.driver).drive_selection(binding, &t.root),
        Ok(Progress::Uncertain)
    );
    assert_eq!(t.drive(), Progress::Applied);
    assert!(t.snapshot().rechecking());
    for index in 0..2 {
        assert_eq!(t.driver.have(binding, index), Ok(false));
    }
    let mut worker = t.host.checkpoints(&t.driver);
    wait(|| {
        worker
            .recheck(binding, None)
            .expect("full scan")
            .then_some(())
    });
    drop(worker);
    let sealed = t.snapshot();
    assert_eq!(sealed.completion(), Some(Completion::Incomplete));
    assert_eq!(sealed.control_version(), damaged.control_version());
    let saved = t
        .host
        .store
        .checkpoint(t.host.history, &sealed)
        .expect("recheck")
        .expect("sealed");
    assert_eq!(saved.verified(), [piece != 0, piece != 1]);
    for index in 0..2 {
        assert_eq!(t.driver.have(binding, index), Ok(index != piece));
    }
    assert_eq!(t.drive(), Progress::Applied);
    assert!(!t.settle().paused);
    write(&t, piece, bytes);
    retire(&t);
    assert_eq!(t.snapshot().control_version(), damaged.control_version());
    t
}
