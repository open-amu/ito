//! A page can settle several pieces before the next submission stalls.
//! Advance only over the settled ones, even when the whole call fails.

use super::{Picker, RecheckPage, RecheckStop};
use crate::checkpoint::*;
use ito_runtime::{Checkpoints, RecheckState};

#[test]
fn a_page_with_a_hit_and_a_miss_counts_both_once_before_a_refusal_or_wait() {
    let failure = StoreFailure::Unavailable;
    for stop in [RecheckStop::Refused(failure), RecheckStop::Pending] {
        let (trial, saved) = restart::prepared();
        let picker = Picker::replacement(&trial, saved.selection(), "test/2");
        let binding = restart::handoff(&trial, &picker);
        let h = &trial.host;
        let clock = Clock::default();
        let mut worker =
            Checkpoints::new(h.store.as_ref(), h.history, &picker, &h.scheduler, &clock);
        let paused = trial.snapshot();
        let totals = trial.db.totals();
        // One verified boundary, one damaged piece, three excluded pieces,
        // then a one-byte tail left for the next turn.
        assert_eq!(worker.recheck(binding, None), Ok(false));
        assert_eq!(picker.pending.take(), Some(1));
        picker.submitted.borrow_mut().push(2);
        picker
            .verified
            .set([false, true, false, false, false, false, false]);
        picker.next.set(3);
        if stop == RecheckStop::Pending {
            picker.submitted.borrow_mut().push(6);
            picker.pending.set(Some(6));
        }
        picker.deferred.set(Some(Ok(RecheckPage {
            next: 6,
            missing_bytes: 4,
            stop,
        })));
        let result = worker.recheck(binding, None);
        let sample = worker.recheck_progress().expect("settled prefix");
        assert_eq!((sample.checked_bytes, sample.wanted_bytes), (8, 9));
        if stop == RecheckStop::Pending {
            assert_eq!(result, Ok(false));
            assert_eq!(sample.phase, RecheckState::Waiting { piece_index: 6 });
        } else {
            let cause = WorkerError::Storage(failure);
            assert_eq!(result, Err(cause.clone()));
            assert_eq!(
                sample.phase,
                RecheckState::Blocked {
                    cause,
                    since: Duration::ZERO
                }
            );
            assert_eq!(worker.recheck(binding, None), Ok(false));
        }
        picker.defer_poll(None);
        assert_eq!(worker.recheck(binding, None), Ok(false));
        assert_eq!(worker.recheck_progress().expect("pending").checked_bytes, 8);
        assert_eq!(worker.recheck(binding, None), Ok(false));
        assert_eq!(worker.recheck_progress().expect("settled").checked_bytes, 9);
        assert_eq!(&*picker.submitted.borrow(), &[1, 2, 6]);
        assert_eq!(trial.snapshot(), paused);
        assert_eq!(trial.db.totals(), totals);
        assert_eq!(worker.recheck(binding, None), Ok(true));
        let sealed = h
            .store
            .checkpoint(h.history, &trial.snapshot())
            .expect("load")
            .expect("seal");
        assert_eq!(
            sealed.verified(),
            &[false, true, false, false, false, false, true]
        );
    }
}

#[test]
fn a_malformed_page_never_moves_the_cursor_or_records_missing_bytes() {
    use RecheckStop::{Pending, Refused, Turn};
    use StoreFailure::{InvalidPlan, OutOfRange};
    let (trial, saved) = restart::prepared();
    let picker = Picker::replacement(&trial, saved.selection(), "test/2");
    let binding = restart::handoff(&trial, &picker);
    let mut worker = trial.host.checkpoints(&picker);
    let before = trial.snapshot();
    for (next, missing_bytes, stop, cause) in [
        (0, 0, Turn, OutOfRange),
        (1, 0, Turn, InvalidPlan),
        (8, 0, Turn, OutOfRange),
        (7, 0, Pending, InvalidPlan),
        (4, 4, Refused(StoreFailure::Busy), InvalidPlan),
        (2, 5, Turn, InvalidPlan),
        (2, 1, Turn, InvalidPlan),
        (7, 3, Turn, InvalidPlan),
    ] {
        picker.deferred.set(Some(Ok(RecheckPage {
            next,
            missing_bytes,
            stop,
        })));
        assert_eq!(
            worker.recheck(binding, None),
            Err(WorkerError::Storage(cause))
        );
        assert_eq!(worker.recheck_progress().expect("blocked").checked_bytes, 0);
    }
    assert_eq!(worker.recheck(binding, None), Ok(false));
    assert_eq!(&*picker.submitted.borrow(), &[1]);
    assert_eq!(trial.snapshot(), before);
}
