//! A temporary halt must not manufacture a user command, drop another
//! writer's claim, repeat a successful flush or hide an unclosed handle.

#[path = "shutdown/admission.rs"]
mod admission;
#[path = "shutdown/driver.rs"]
mod driver;

use super::*;
use driver::Sessions;
use ito_domain::Desired;
use ito_runtime::shutdown::ShutdownState;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(5);

fn marker(t: &Trial) -> (bool, u64, u64) {
    t.db.reader().query_row("SELECT clean,s.high_water,e.high_water FROM shutdown_marker s JOIN event_cursor e USING(singleton)",[],
    |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).expect("durable marker")
}

#[test]
fn an_async_halt_flushes_both_writers_and_retries_only_the_one_still_closing() {
    let t = installed();
    let before = t.snapshot();
    let (second, other) = budget::another_task(&t);
    let sessions = Sessions::new(&t, Some((&second, other)));
    let h = &t.host;
    let mut shutdown = h
        .managed_shutdown(&sessions, &t.root, &[t.binding, other])
        .expect("coordinator");
    sessions.pending.set(true);
    assert_eq!(shutdown.close(Duration::ZERO), Ok(ShutdownState::TimedOut));
    assert_eq!(
        &*sessions.calls.borrow(),
        &[(t.binding, "pause"), (other, "pause")]
    );
    assert_eq!(
        h.checkpoints(&Observer::new(&t)).periodic(t.binding),
        Err(WorkerError::Storage(StoreFailure::Closed))
    );
    sessions.closing.set(true);
    assert_eq!(shutdown.close(WAIT), Ok(ShutdownState::Pending));
    assert!(!marker(&t).0);
    let partial = h
        .store
        .control_snapshot(h.history, t.binding)
        .expect("internal facts")
        .task;
    assert_eq!(partial.desired(), Desired::Run);
    assert_eq!(partial.control_version(), before.control_version());
    assert_eq!(partial.revision().get(), before.revision().get() + 1);
    assert_eq!(partial.checkpoint_serial().expect("final").get(), 1);
    assert_eq!(shutdown.close(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(shutdown.close(Duration::ZERO), Ok(ShutdownState::Clean));
    assert_eq!(
        &*sessions.calls.borrow(),
        &[
            (t.binding, "pause"),
            (other, "pause"),
            (t.binding, "pause"),
            (t.binding, "flush"),
            (t.binding, "close"),
            (other, "flush"),
            (other, "close"),
            (t.binding, "close")
        ]
    );
    let (clean, certified, current) = marker(&t);
    assert!(clean);
    assert_eq!(current, certified);
    assert_eq!(t.counts(), (2, 2, 2, 2));
    let next = t.db.reopen();
    assert!(next.store.previously_clean());
    assert_eq!(
        next.snapshot(t.client.scope, before.execution().task),
        partial
    );
    next.close();
}

#[test]
fn an_unclosed_handle_keeps_the_profile_dirty_despite_a_valid_driver_statement() {
    let t = installed();
    let h = &t.host;
    let sessions = Sessions::new(&t, None);
    sessions.held.set(true);
    let mut shutdown = h
        .managed_shutdown(&sessions, &t.root, &[t.binding])
        .expect("coordinator");
    assert_eq!(shutdown.close(WAIT), Ok(ShutdownState::Pending));
    assert!(!marker(&t).0);
    assert_eq!(shutdown.close(WAIT), Ok(ShutdownState::Pending));
    assert_eq!(sessions.calls.borrow().len(), 3);
    t.driver.retire();
    assert_eq!(shutdown.close(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(sessions.calls.borrow().len(), 3);
    assert!(marker(&t).0);
}

#[test]
fn flush_failure_and_a_foreign_close_do_not_advance_the_clean_marker() {
    let t = installed();
    let before = t.snapshot();
    let sessions = Sessions::new(&t, None);
    let mut shutdown = t
        .host
        .managed_shutdown(&sessions, &t.root, &[t.binding])
        .expect("coordinator");
    sessions.failure.set(Some(StoreFailure::Full));
    assert_eq!(
        shutdown.close(WAIT),
        Err(WorkerError::Storage(StoreFailure::Full))
    );
    assert_eq!(
        t.host
            .store
            .control_snapshot(t.host.history, t.binding)
            .expect("internal facts")
            .task,
        before
    );
    assert!(!marker(&t).0);
    sessions.mismatch.set(true);
    assert_eq!(
        shutdown.close(WAIT),
        Err(WorkerError::Storage(StoreFailure::UnmatchedBinding))
    );
    assert!(!marker(&t).0);
    assert_eq!(shutdown.close(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(
        &*sessions.calls.borrow(),
        &[
            (t.binding, "pause"),
            (t.binding, "flush"),
            (t.binding, "flush"),
            (t.binding, "close"),
            (t.binding, "close")
        ]
    );
}

#[test]
fn an_incomplete_host_or_an_outstanding_user_pause_never_seals_admission() {
    let t = installed();
    let sessions = Sessions::new(&t, None);
    let h = &t.host;
    let mut missing = h
        .managed_shutdown(&sessions, &t.root, &[])
        .expect("empty host");
    assert_eq!(
        missing.close(WAIT),
        Err(WorkerError::Storage(StoreFailure::UnmatchedBinding))
    );
    assert!(matches!(
        h.managed_shutdown(&sessions, &t.root, &[t.binding, t.binding]),
        Err(WorkerError::Storage(StoreFailure::UnmatchedBinding))
    ));
    pause(&t);
    let mut shutdown = h
        .managed_shutdown(&sessions, &t.root, &[t.binding])
        .expect("coordinator");
    assert_eq!(
        shutdown.close(WAIT),
        Err(WorkerError::Storage(StoreFailure::Busy))
    );
    assert!(sessions.calls.borrow().is_empty());
    assert_eq!(
        h.controls(&t.driver).drive(t.binding),
        Ok(Progress::Applied)
    );
    assert_eq!(shutdown.close(WAIT), Ok(ShutdownState::Clean));
    let next = t.db.reopen();
    let task = next.snapshot(t.client.scope, t.binding.attempt.execution.task);
    assert_eq!(task.desired(), Desired::Paused);
    assert_eq!(task.writers().binding_paused(t.binding), Some(true));
    next.close();
}

#[test]
fn a_pending_reselection_preserves_the_previous_confirmation_but_prevents_shutdown() {
    let t = installed();
    pause(&t);
    let h = &t.host;
    assert_eq!(
        h.controls(&t.driver).drive(t.binding),
        Ok(Progress::Applied)
    );
    let first = choice(&[file(7)]);
    let retry = first.for_recheck(first.key()).expect("new version");
    h.files(&t.root)
        .select(t.request(4), t.input(retry))
        .expect("pending");
    let pending = t.snapshot();
    assert!(matches!(
        pending.selection(),
        Some(SelectionStatus::Pending(_))
    ));
    let sessions = Sessions::new(&t, None);
    let mut shutdown = h
        .managed_shutdown(&sessions, &t.root, &[t.binding])
        .expect("coordinator");
    assert_eq!(
        shutdown.close(WAIT),
        Err(WorkerError::Storage(StoreFailure::Busy))
    );
    assert!(sessions.calls.borrow().is_empty());
    assert_eq!(t.snapshot(), pending);
    h.service
        .submit(
            t.client
                .resume(5, pending.execution().task, pending.control_version()),
        )
        .expect("resume pending choice");
    assert_eq!(
        h.controls(&t.driver).drive_selection(t.binding, &t.root),
        Ok(Progress::Applied)
    );
}

#[test]
fn a_corrupt_final_sample_cannot_be_acknowledged_using_the_previous_valid_copy() {
    let t = installed();
    let h = &t.host;
    h.checkpoints(&Observer::new(&t))
        .periodic(t.binding)
        .expect("earlier flush");
    let sessions = Sessions::new(&t, None);
    sessions.closing.set(true);
    let mut shutdown = h
        .managed_shutdown(&sessions, &t.root, &[t.binding])
        .expect("coordinator");
    assert_eq!(shutdown.close(WAIT), Ok(ShutdownState::Pending));
    let db = rusqlite::Connection::open(t.db.path()).expect("inject damage");
    assert_eq!(
        db.execute(
            "UPDATE checkpoints SET digest=zeroblob(32) WHERE serial=2",
            []
        )
        .expect("damage latest"),
        1
    );
    assert_eq!(
        shutdown.close(WAIT),
        Err(WorkerError::Storage(StoreFailure::Corrupt))
    );
    assert!(!marker(&t).0);
    assert_eq!(t.counts(), (1, 1, 1, 1));
}

#[test]
fn a_writer_before_selection_needs_the_base_lock_but_cannot_manufacture_a_sample() {
    let t = Trial::new();
    let before = t.snapshot();
    let sessions = Sessions::new(&t, None);
    let mut shutdown = t
        .host
        .managed_shutdown(&sessions, &t.root, &[t.binding])
        .expect("coordinator");
    assert_eq!(shutdown.close(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(
        &*sessions.calls.borrow(),
        &[(t.binding, "pause"), (t.binding, "close")]
    );
    let next = t.db.reopen();
    assert_eq!(
        next.snapshot(t.client.scope, before.execution().task),
        before
    );
    assert_eq!(before.checkpoint_serial(), None);
    next.close();
}

#[test]
fn a_halt_failure_does_not_skip_an_independent_root_or_repeat_its_pause() {
    use ito_runtime::{ElapsedClock, shutdown::ManagedShutdown};
    let t = installed();
    let h = &t.host;
    let dir = tempfile::tempdir().expect("other volume root");
    let root = Root::register(dir.path(), h.history.profile).expect("register");
    let (second, other) = budget::task_on_root(&t, &root);
    let sessions = Sessions::new(&t, Some((&second, other)));
    sessions.pause_error.set(Some(StoreFailure::Unavailable));
    let clock = ElapsedClock::default();
    let mut shutdown = ManagedShutdown::with_roots(
        h.store.as_ref(),
        h.history,
        &h.scheduler,
        &sessions,
        &clock,
        [(t.binding, &t.root), (other, &root)],
    )
    .expect("two registered roots");
    assert_eq!(
        shutdown.close(WAIT),
        Err(WorkerError::Storage(StoreFailure::Unavailable))
    );
    assert_eq!(
        &*sessions.calls.borrow(),
        &[(t.binding, "pause"), (other, "pause")]
    );
    assert!(!marker(&t).0);
    assert_eq!(shutdown.close(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(
        sessions
            .calls
            .borrow()
            .iter()
            .filter(|call| **call == (other, "pause"))
            .count(),
        1
    );
    assert_eq!(t.counts(), (2, 2, 2, 2));
    assert!(marker(&t).0);
}
