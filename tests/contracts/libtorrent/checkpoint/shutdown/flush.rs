//! Losing the output root can delay a pause flush or the final path audit.
//! Keep the original action and file locks until the root returns.

use super::*;
use ito_ports::control::{
    ControlDriver, ControlStore, Outcome, Pending, Proposal, StopPageRequest,
};

#[test]
fn a_pause_waiting_for_the_root_finishes_its_flush_without_a_second_send() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    let task = t.accept(2, choice.clone());
    let binding = t.binding;
    let history = t.host.history;
    let store = &*t.host.store;
    let inspect = || store.control_snapshot(history, binding).expect("snapshot");
    t.driver
        .submit_piece(&task, 0, pieces::first())
        .expect("piece");
    assert!(!t.settle().paused);
    assert_eq!(t.driver.have(binding, 0), Ok(true));
    t.host
        .service
        .submit(
            t.client
                .pause(3, task.execution().task, task.control_version()),
        )
        .expect("pause");
    let before = inspect();
    assert_eq!(before.task.writers().binding_paused(binding), Some(false));
    let proposal = Proposal::for_binding(&before.task, binding).expect("pause");
    let action = store.begin_control(history, proposal).expect("one send");
    let page = StopPageRequest {
        offset: 0,
        limit: 1,
    };

    // No other disk work is pending. The driver can issue the motion
    // immediately. Only its subsequent flush needs the root.
    let scratch = ManagedDir::new().expect("sibling");
    let moved = scratch.path().join("output");
    fs::rename(t.dir.path(), &moved).expect("move after grant");
    let sent = t.driver.control(action, page);
    assert_eq!(sent.outcome, Outcome::Unknown);
    assert_eq!(
        store.finish_control(history, action, sent),
        Ok(Progress::Uncertain)
    );
    let totals = t.db.totals();
    let pending = Some(Pending::Inspect { action, offset: 0 });
    assert_eq!(inspect().pending, pending);
    assert_eq!(wait(|| t.driver.pump(binding).err()), DriverError::Pending);
    for _ in 0..2 {
        let report = t.driver.inspect_control(action, page);
        assert_eq!(report.outcome, Outcome::Unknown);
        assert_eq!(
            store.finish_control(history, action, report),
            Ok(Progress::Uncertain)
        );
        let held = inspect();
        assert_eq!(held.pending, pending);
        assert_eq!(held.task, before.task);
        assert_eq!(held.claim, before.claim);
        assert_eq!(t.db.totals(), totals);
        assert_eq!(t.driver.pump(binding), Err(DriverError::Pending));
    }

    fs::rename(moved, t.dir.path()).expect("return original root");
    let applied = wait(|| {
        let report = t.driver.inspect_control(action, page);
        (report.outcome != Outcome::Unknown).then_some(report)
    });
    assert_eq!(applied.outcome, Outcome::Applied);
    assert_eq!(
        store.finish_control(history, action, applied),
        Ok(Progress::Applied)
    );
    let after = inspect();
    assert_eq!(after.pending, None);
    assert_eq!(after.claim, before.claim);
    assert_eq!(after.task.control_version(), before.task.control_version());
    assert_eq!(
        after.task.revision().get(),
        before.task.revision().get() + 1
    );
    assert_eq!(after.task.writers().binding_paused(binding), Some(true));
    assert_eq!(
        t.db.totals(),
        ito_contracts::Totals {
            events: totals.events + 1,
            ..totals
        }
    );
    assert_eq!(
        t.host.controls(&t.driver).drive(binding),
        Ok(Progress::Idle)
    );
    assert!(t.settle().paused);
    pause(&t);
    assert_eq!(capture(&t, &choice, true).verified, [true, false]);
    assert_eq!(close(&t), Ok(StoppedWriter { history, binding }));
    assert_eq!(t.snapshot(), after.task);
    t.driver.close().expect("join");
}

#[test]
fn losing_the_root_after_capture_keeps_both_locks_until_the_same_writer_closes() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    let task = t.accept(2, choice.clone());
    let binding = t.binding;
    let history = t.host.history;
    let store = &*t.host.store;
    let group = store
        .manifest(history, task.execution().task)
        .expect("claim");
    let claim = || {
        store
            .control_snapshot(history, binding)
            .expect("writer")
            .claim
    };
    let original = ito_ports::store::Claim::held_by(&task);
    assert_eq!(claim(), original);
    let totals = t.db.totals();
    pause(&t);
    assert_eq!(capture(&t, &choice, true).verified, [false, false]);

    // Independent opens follow the original objects through both renames.
    // Probe the exclusive writer separately from the shared group lease.
    let directory = fs::File::open(t.dir.path().join(group.name())).expect("writer");
    let lease =
        fs::File::open(t.dir.path().join(format!(".ito-lease-{}", group.name()))).expect("lease");
    let held = || {
        for pin in [&directory, &lease] {
            assert!(matches!(pin.try_lock(), Err(fs::TryLockError::WouldBlock)));
        }
    };
    held();
    let scratch = ManagedDir::new().expect("sibling");
    let moved = scratch.path().join("output");
    fs::rename(t.dir.path(), &moved).expect("move after capture");
    let pending = || t.driver.close_writer(history, binding);
    // The offer is nonblocking. Wait until the owner has actually
    // stopped the transfer before checking the retained file locks.
    wait(|| {
        assert_eq!(pending(), Err(StoreFailure::Busy));
        (t.driver.pump(binding) == Err(DriverError::Closed)).then_some(())
    });
    for _ in 0..3 {
        assert_eq!(t.driver.pump(binding), Err(DriverError::Closed));
        assert_eq!(pending(), Err(StoreFailure::Busy));
        held();
        assert_eq!(claim(), original);
        assert_eq!(t.snapshot(), task);
        assert_eq!(t.db.totals(), totals);
    }
    fs::rename(moved, t.dir.path()).expect("return original root");
    let receipt = StoppedWriter { history, binding };
    assert_eq!(close(&t), Ok(receipt));
    assert_eq!(pending(), Ok(receipt));
    directory.try_lock().expect("writer released");
    lease.try_lock().expect("drain possible");
    assert_eq!(claim(), original);
    assert_eq!(t.snapshot(), task);
    assert_eq!(t.db.totals(), totals);
    t.driver.close().expect("join");
}

#[test]
fn losing_the_root_during_the_final_capture_requires_a_fresh_audit_on_the_same_binding() {
    let t = Trial::new(pieces::metadata(), 64);
    let choice = t.choose(&[file(2)]);
    let task = t.accept(2, choice.clone());
    let binding = t.binding;
    let history = t.host.history;
    let inspect = || {
        t.host
            .store
            .control_snapshot(history, binding)
            .expect("snapshot")
    };
    let claim = inspect().claim;
    let totals = t.db.totals();
    pause(&t);
    let scratch = ManagedDir::new().expect("sibling");
    let moved = scratch.path().join("output");
    fs::rename(t.dir.path(), &moved).expect("move after pause");
    for _ in 0..2 {
        assert!(matches!(
            t.driver.capture(history, binding, &choice, true),
            Err(StoreFailure::Busy)
        ));
        assert_eq!(
            t.driver.close_writer(history, binding),
            Err(StoreFailure::Busy)
        );
        assert_eq!(
            t.driver.retire_unsealed(history, binding),
            Err(StoreFailure::Unauthorized)
        );
        assert_eq!(inspect().claim, claim);
        assert_eq!(t.snapshot(), task);
        assert_eq!(t.db.totals(), totals);
    }
    fs::rename(moved, t.dir.path()).expect("return original root");
    assert_eq!(capture(&t, &choice, true).verified, [false, false]);
    assert_eq!(close(&t), Ok(StoppedWriter { history, binding }));
    assert_eq!(inspect().claim, claim);
    assert_eq!(t.snapshot(), task);
    assert_eq!(t.db.totals(), totals);
    t.driver.close().expect("join");
}
