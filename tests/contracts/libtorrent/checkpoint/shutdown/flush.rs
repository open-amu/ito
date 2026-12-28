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
