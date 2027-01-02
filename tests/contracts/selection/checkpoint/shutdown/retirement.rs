//! A successful handoff changes only the execution. A missing statement,
//! a stale session or a live file handle must leave its claim intact.

#[path = "retirement/contention.rs"]
mod contention;
#[path = "retirement/exit.rs"]
mod exit;
#[path = "retirement/released.rs"]
mod released;
#[path = "retirement/unsent.rs"]
mod unsent;

use super::*;
use ito_contracts::Totals;
use ito_domain::{Creation, Execution};
use ito_ports::{files::FileStore, shutdown::ShutdownStore};
use ito_runtime::Retirements;

fn successor(t: &Trial) -> Session {
    next_session(t.binding.attempt.execution.session)
}

fn next_session(old: Session) -> Session {
    Session {
        epoch: InstanceEpoch::new(old.epoch.get() + 1).expect("fresh session"),
        ..old
    }
}

fn check_handoff(t: &Trial, before: &Task, totals: Totals, next: Execution) {
    let task = t.snapshot();
    assert_eq!(task.creation(), Creation::Ready);
    assert_eq!(task.execution(), next);
    assert_ne!(next.id, before.execution().id);
    assert_eq!(
        next.generation.get(),
        before.execution().generation.get() + 1
    );
    assert_eq!(next.task, before.execution().task);
    assert_eq!(next.session, next_session(before.execution().session));
    assert_eq!(task.control_version(), before.control_version());
    assert_eq!(task.desired(), before.desired());
    assert_eq!(task.revision().get(), before.revision().get() + 1);
    assert_eq!(task.checkpoint_serial(), None);
    assert_eq!(task.writers().bindings().count(), 0);
    assert_eq!(t.host.store.check_writers(t.host.history, &[]), Ok(()));
    assert_eq!(
        t.db.totals(),
        Totals {
            executions: totals.executions + 1,
            effects: totals.effects + 1,
            events: totals.events + 1,
            ..totals
        }
    );
    assert_eq!(t.host.scheduler.usage().expect("returned").messages, 0);
}

#[test]
fn a_writer_before_selection_retires_without_a_checkpoint_or_an_automatic_create() {
    let t = Trial::new();
    let sessions = Sessions::new(&t, None);
    let clock = Clock::default();
    let h = &t.host;
    let mut worker = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    let before = t.snapshot();
    let totals = t.db.totals();
    let task = before.execution().task;
    let original = h.store.manifest(h.history, task).expect("original claim");
    let (_dir, wrong) = ito_contracts::managed_root(h.history.profile);
    assert!(worker.retire(task, successor(&t), &wrong).is_err());
    assert!(worker.retire(task, h.session, &t.root).is_err());
    assert!(sessions.calls.borrow().is_empty());
    assert_eq!(t.snapshot(), before);
    let next = worker
        .retire(task, successor(&t), &t.root)
        .expect("retirement");
    check_handoff(&t, &before, totals, next);
    assert_eq!(
        sessions.calls.borrow().as_slice(),
        &[(t.binding, "pause"), (t.binding, "close")]
    );
    assert!(h.store.manifest(h.history, task) == Ok(original));
    let retired = t.snapshot();
    assert!(worker.retire(task, successor(&t), &t.root).is_err());
    assert_eq!(t.snapshot(), retired);
    h.store.close().expect("reopen");
    let host = t.db.reopen();
    assert_eq!(host.snapshot(t.client.scope, task), retired);
    let driver = Driver::with_writer(next.session, BindingId::new(91).expect("fresh binding"));
    let grant = host
        .delivery(&driver)
        .dispatch_files(task, &t.root)
        .expect("new grant");
    assert_eq!(grant.execution, next);
    assert_eq!(grant.number.get(), 1);
    driver.retire();
    host.close();
}

#[test]
fn a_busy_close_and_lingering_handle_do_not_repeat_a_confirmed_flush() {
    let t = installed();
    let sessions = Sessions::new(&t, None);
    let h = &t.host;
    let clock = Clock::default();
    let mut worker = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    let before = t.snapshot();
    let task = before.execution().task;
    let mut step = || worker.retire(task, successor(&t), &t.root);
    let busy = Err(StoreFailure::Busy.into());
    sessions.pending.set(true);
    assert_eq!(step(), busy);
    assert_eq!(t.snapshot(), before);
    sessions.closing.set(true);
    assert_eq!(step(), busy);
    let sealed = t.snapshot();
    let totals = t.db.totals();
    assert!(sealed.checkpoint_serial().is_some());
    sessions.mismatch.set(true);
    assert_eq!(step(), Err(StoreFailure::UnmatchedBinding.into()));
    sessions.held.set(true);
    assert_eq!(step(), busy);
    assert_eq!(step(), busy);
    assert_eq!(t.snapshot(), sealed);
    assert_eq!(t.db.totals(), totals);
    t.driver.retire();
    let next = step().expect("retry drain");
    check_handoff(&t, &sealed, totals, next);
    assert!(matches!(
        t.snapshot().selection(),
        Some(SelectionStatus::Pending(_))
    ));
    assert!(t.snapshot().needs_full_recheck());
    assert_eq!(
        sessions.calls.borrow().as_slice(),
        &[
            (t.binding, "pause"),
            (t.binding, "pause"),
            (t.binding, "flush"),
            (t.binding, "close"),
            (t.binding, "close"),
            (t.binding, "close")
        ]
    );
}

#[test]
fn a_removed_writer_cannot_be_retired_instead_of_released() {
    let t = installed();
    remove(&t);
    let task = t.snapshot();
    let totals = t.db.totals();
    let sessions = Sessions::new(&t, None);
    let h = &t.host;
    let clock = Clock::default();
    let mut worker = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    assert!(
        worker
            .retire(task.execution().task, successor(&t), &t.root)
            .is_err()
    );
    assert!(sessions.calls.borrow().is_empty());
    assert_eq!(t.snapshot(), task);
    assert_eq!(t.db.totals(), totals);
}

#[test]
fn a_pause_accepted_while_draining_a_closed_writer_reaches_the_successor() {
    let t = installed();
    let sessions = Sessions::new(&t, None);
    let h = &t.host;
    let clock = Clock::default();
    let mut worker = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    let task = t.snapshot().execution().task;
    sessions.held.set(true);
    assert_eq!(
        worker.retire(task, successor(&t), &t.root),
        Err(StoreFailure::Busy.into())
    );
    assert_eq!(sessions.calls.borrow().len(), 3);
    let serial = t.snapshot().checkpoint_serial().expect("flushed");
    pause(&t);
    let paused = t.snapshot();
    assert_eq!(paused.desired(), Desired::Paused);
    assert_eq!(paused.checkpoint_serial(), Some(serial));
    let totals = t.db.totals();
    t.driver.retire();
    let next = worker
        .retire(task, successor(&t), &t.root)
        .expect("carry latest intent");
    check_handoff(&t, &paused, totals, next);
    assert_eq!(sessions.calls.borrow().len(), 3);
}
