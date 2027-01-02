//! Candidate observations belong to the current worker. Repeated waits,
//! missed turns and replayed seals must never charge a piece twice.

use super::*;
use ito_runtime::{Checkpoints, RecheckProgress, RecheckState};

fn observe<S, R: ?Sized>(worker: &Checkpoints<'_, S, R>) -> RecheckProgress {
    worker.recheck_progress().expect("attempted recheck")
}

#[test]
fn count_whole_boundaries_a_failed_candidate_and_the_short_tail_once_each() {
    let (trial, saved) = restart::prepared();
    let h = &trial.host;
    let picker = Picker::replacement(&trial, saved.selection(), "test/2");
    let binding = restart::handoff(&trial, &picker);
    let clock = Clock::default();
    let mut worker = Checkpoints::new(h.store.as_ref(), h.history, &picker, &h.scheduler, &clock);
    assert_eq!(worker.recheck_progress(), None);
    let before = trial.db.totals();
    let mut checked_bytes = 0;
    clock.set(500);
    // The new format includes boundary piece 1, damaged piece 2 and the
    // one-byte tail. The two selected files in piece 2 share a single hash.
    for (piece_index, width) in [(1, 4), (2, 4), (6, 1)] {
        assert_eq!(worker.recheck(binding, None), Ok(false));
        let expected = RecheckState::Waiting { piece_index };
        assert_eq!(observe(&worker).phase, expected);
        for _ in 0..3 {
            picker.defer_poll(None);
            assert_eq!(worker.recheck(binding, None), Ok(false));
            let report = observe(&worker);
            assert_eq!(report.binding, binding);
            assert_eq!(report.checked_bytes, checked_bytes);
            assert_eq!(report.wanted_bytes, 9);
            assert_eq!(report.phase, expected);
            assert_eq!(report.blocked_for(), None);
        }
        assert_eq!(worker.recheck(binding, None), Ok(false));
        checked_bytes += width;
        assert_eq!(observe(&worker).checked_bytes, checked_bytes);
        assert_eq!(observe(&worker).phase, RecheckState::Advancing);
    }
    assert_eq!(trial.db.totals(), before);
    assert_eq!(&*picker.submitted.borrow(), &[1, 2, 6]);
    clock.set(950);
    assert_eq!(worker.recheck(binding, None), Ok(true));
    let final_sample = RecheckProgress {
        binding,
        elapsed: Duration::from_millis(450),
        checked_bytes: 9,
        wanted_bytes: 9,
        phase: RecheckState::Complete,
    };
    assert_eq!(observe(&worker), final_sample);
    clock.set(5000);
    assert_eq!(worker.recheck(binding, None), Ok(true));
    assert_eq!(observe(&worker), final_sample);
    assert_eq!(h.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn a_continuous_block_has_one_start_until_the_cause_changes_or_the_driver_progresses() {
    let (trial, saved) = restart::prepared();
    let picker = Picker::replacement(&trial, saved.selection(), "test/1");
    let binding = restart::handoff(&trial, &picker);
    let h = &trial.host;
    let clock = Clock::default();
    let mut worker = Checkpoints::new(h.store.as_ref(), h.history, &picker, &h.scheduler, &clock);
    clock.set(10);
    assert_eq!(worker.recheck(binding, None), Ok(false));
    let paused = trial.snapshot();
    let counts = trial.db.totals();
    for (time, failure, since) in [
        (20, StoreFailure::Busy, 10),
        (70, StoreFailure::Busy, 10),
        (75, StoreFailure::Unavailable, 65),
    ] {
        clock.set(time);
        picker.defer_poll(Some(failure));
        let cause = WorkerError::Storage(failure);
        assert_eq!(worker.recheck(binding, None), Err(cause.clone()));
        clock.set(time + 1);
        let report = observe(&worker);
        assert_eq!(report.elapsed, Duration::from_millis(time + 1 - 10));
        assert_eq!(report.checked_bytes, 0);
        assert_eq!(report.wanted_bytes, 5);
        assert_eq!(
            report.phase,
            RecheckState::Blocked {
                cause,
                since: Duration::from_millis(since)
            }
        );
        assert_eq!(
            report.blocked_for(),
            Some(Duration::from_millis(time + 1 - 10 - since))
        );
    }
    picker.defer_poll(None);
    assert_eq!(worker.recheck(binding, None), Ok(false));
    assert_eq!(
        observe(&worker).phase,
        RecheckState::Waiting { piece_index: 2 }
    );
    assert_eq!(observe(&worker).blocked_for(), None);
    assert_eq!(worker.recheck(binding, None), Ok(false));
    assert_eq!(observe(&worker).checked_bytes, 4);
    assert_eq!(trial.snapshot(), paused);
    assert_eq!(trial.db.totals(), counts);
    assert_eq!(&*picker.submitted.borrow(), &[2]);
}

#[test]
fn a_foreign_call_cannot_drop_the_active_permit_or_steal_the_measurement() {
    let (trial, saved) = restart::prepared();
    let (_second, unrelated) = budget::another_task(&trial);
    let picker = Picker::replacement(&trial, saved.selection(), "test/1");
    let binding = restart::handoff(&trial, &picker);
    let h = &trial.host;
    let mut worker = h.checkpoints(&picker);
    assert_eq!(worker.recheck(binding, None), Ok(false));
    let held = h.scheduler.usage().expect("reserved");
    for foreign in [unrelated, trial.binding] {
        assert_eq!(
            worker.recheck(foreign, None),
            Err(WorkerError::Storage(StoreFailure::Busy))
        );
    }
    assert_eq!(observe(&worker).binding, binding);
    assert_eq!(
        observe(&worker).phase,
        RecheckState::Waiting { piece_index: 2 }
    );
    assert_eq!(h.scheduler.usage(), Ok(held));
    assert_eq!(worker.recheck(binding, None), Ok(false));
    assert_eq!(observe(&worker).checked_bytes, 4);
    assert_eq!(worker.recheck(binding, None), Ok(false));
    drop(worker);

    // The driver retains the in-flight tail. A new worker observes one
    // completion and never reconstructs work from the old cursor offset.
    let mut successor = h.checkpoints(&picker);
    assert_eq!(successor.recheck_progress(), None);
    assert_eq!(successor.recheck(binding, None), Ok(false));
    assert_eq!(observe(&successor).checked_bytes, 1);
    assert_eq!(observe(&successor).wanted_bytes, 1);
    assert_eq!(successor.recheck(binding, None), Ok(true));
    assert_eq!(observe(&successor).checked_bytes, 1);
    assert_eq!(observe(&successor).wanted_bytes, 1);
    assert_eq!(&*picker.submitted.borrow(), &[2, 6]);
    let mut observer = h.checkpoints(&picker);
    assert_eq!(observer.recheck(binding, None), Ok(true));
    assert_eq!(observe(&observer).checked_bytes, 0);
    assert_eq!(observe(&observer).wanted_bytes, 0);
}

#[test]
fn readback_and_seal_failures_are_observable_even_without_a_candidate_to_poll() {
    let (trial, saved) = restart::prepared();
    let picker = Picker::replacement(&trial, saved.selection(), "test/2");
    let binding = restart::handoff(&trial, &picker);
    let h = &trial.host;
    let clock = Clock::default();
    let mut worker = Checkpoints::new(h.store.as_ref(), h.history, &picker, &h.scheduler, &clock);
    let error = worker
        .recheck(trial.binding, None)
        .expect_err("old execution");
    let blocked = observe(&worker);
    assert_eq!(blocked.binding, trial.binding);
    assert_eq!(
        blocked.phase,
        RecheckState::Blocked {
            cause: error,
            since: Duration::ZERO
        }
    );
    assert_eq!(blocked.checked_bytes, 0);
    assert_eq!(blocked.wanted_bytes, 0);
    clock.set(250);
    for _ in 0..6 {
        assert_eq!(worker.recheck(binding, None), Ok(false));
    }
    picker.mislabel_next_capture(saved.format());
    let cause = WorkerError::IncompatibleCheckpoint(binding.attempt.execution.session);
    assert_eq!(worker.recheck(binding, None), Err(cause.clone()));
    assert_eq!(
        observe(&worker).phase,
        RecheckState::Blocked {
            cause,
            since: Duration::ZERO
        }
    );
    assert_eq!(observe(&worker).checked_bytes, 9);
    clock.set(275);
    assert_eq!(worker.recheck(binding, None), Ok(true));
    let complete = observe(&worker);
    assert_eq!(complete.checked_bytes, 9);
    assert_eq!(complete.wanted_bytes, 9);
    assert_eq!(complete.phase, RecheckState::Complete);
    assert_eq!(complete.elapsed, Duration::from_millis(25));
    assert_eq!(&*picker.submitted.borrow(), &[1, 2, 6]);
}
