//! Hold the real urgent release workspace on a second task. A retirement
//! can lose either race without retaining a driver grant across its wait.

use super::*;
use crate::interleaved::{Interleaved, SyncPoint};
use ito_runtime::{Files, SystemClock};
use std::{sync::mpsc::sync_channel, thread, time::Instant};

#[test]
fn a_returned_workspace_shortens_the_wait_before_the_root_check() {
    overlap(false);
}

#[test]
fn a_returned_workspace_after_flush_keeps_the_same_proof_through_retry() {
    overlap(true);
}

fn overlap(after_flush: bool) {
    let t = installed();
    let h = &t.host;
    let root = &t.root;
    let task = t.binding.attempt.execution.task;
    let other = h
        .files(root)
        .create(t.client.create(10, 11, 12), &targets())
        .expect("other");
    h.service
        .submit(t.client.remove(13, other.task, other.control_version))
        .expect("remove");
    let (start, begin) = sync_channel(0);
    let (held, ready) = sync_channel(0);
    let (finish, release) = sync_channel(0);
    let hold = || {
        start.send(()).expect("start release");
        ready
            .recv_timeout(WAIT)
            .expect("release owns file workspace");
    };
    let mut sessions = Sessions::new(&t, None);
    let clock = Clock::default();
    if after_flush {
        sessions.before_close = Some(&hold);
    }
    let mut worker = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    thread::scope(|scope| {
        let releasing = scope.spawn(move || {
            begin.recv_timeout(WAIT).expect("start");
            let guarded = Interleaved {
                root,
                interrupt: &|point| {
                    assert_eq!(point, SyncPoint::BeforeDrain);
                    held.send(()).expect("held");
                    release.recv_timeout(WAIT).expect("return workspace");
                    Ok(())
                },
            };
            Files::new(
                h.store.as_ref(),
                h.history,
                &guarded,
                h.session,
                &h.scheduler,
                &SystemClock,
            )
            .release(other.task)
        });
        if !after_flush {
            hold();
        }
        let result = worker.retire(task, successor(&t), root);
        assert_eq!(result, Err(StoreFailure::Busy.into()));
        assert_eq!(h.scheduler.usage().expect("only release").messages, 1);
        assert_eq!(t.snapshot().checkpoint_serial().is_some(), after_flush);
        assert_eq!(
            sessions.calls.borrow().len(),
            if after_flush { 3 } else { 0 }
        );
        finish.send(()).expect("finish");
        assert_eq!(releasing.join().expect("release"), Ok(true));
    });
    assert_eq!(h.scheduler.usage().expect("free").messages, 0);
    // The release has already committed. A full backoff would exceed
    // the watchdog. The clock does not establish the order of the calls.
    let start = Instant::now();
    worker.wait_to_retry(2 * WAIT).expect("return before wait");
    assert!(start.elapsed() < WAIT, "missed the returned workspace");
    let next = worker.retire(task, successor(&t), root).expect("handoff");
    assert_eq!(t.snapshot().execution(), next);
    assert_eq!(
        sessions.calls.borrow().as_slice(),
        &[
            (t.binding, "pause"),
            (t.binding, "flush"),
            (t.binding, "close")
        ]
    );
    assert_eq!(h.scheduler.usage().expect("returned").messages, 0);
}

#[test]
fn a_new_task_during_close_cannot_leave_the_retirement_using_an_obsolete_execution_number() {
    // A writer without a selection has no new seal to force a replan.
    let t = Trial::new();
    let h = &t.host;
    let task = t.binding.attempt.execution.task;
    let before = t.snapshot();
    let create = || {
        h.files(&t.root)
            .create(t.client.create(10, 11, 12), &targets())
            .expect("allocate the next execution during close");
    };
    let mut sessions = Sessions::new(&t, None);
    sessions.before_close = Some(&create);
    let clock = Clock::default();
    let mut worker = Retirements::new(h.store.as_ref(), h.history, &sessions, &h.scheduler, &clock);
    let next = worker
        .retire(task, successor(&t), &t.root)
        .expect("fresh execution at drain");
    let after = t.snapshot();
    assert_eq!(after.execution(), next);
    assert_eq!(
        next.generation.get(),
        before.execution().generation.get() + 1
    );
    assert_eq!(after.control_version(), before.control_version());
    assert_eq!(after.desired(), before.desired());
    assert_eq!(
        sessions.calls.borrow().as_slice(),
        &[(t.binding, "pause"), (t.binding, "close")]
    );
    assert_eq!(h.scheduler.usage().expect("returned").messages, 0);
}
