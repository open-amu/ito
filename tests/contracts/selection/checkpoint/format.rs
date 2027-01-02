//! The checkpoint dialect only determines which pieces need inspection.
//! Every recovered bit and the new sample must come from the new picker.

#[path = "format/rejection.rs"]
mod rejection;

use super::*;
use ito_ports::checkpoint::CheckpointDriver;

fn handoff(format: &str, expected: &[u32]) {
    let (trial, saved) = restart::prepared();
    let host = &trial.host;
    let files = saved.selection().clone();
    let picker = Picker::replacement(&trial, &files, format);
    let fresh = restart::handoff(&trial, &picker);
    let paused = trial.snapshot();
    assert!(paused.rechecking());
    assert_eq!(host.store.candidates(host.history, &paused), Ok(saved));

    for &index in expected {
        // Reconstruct the worker both during a pending submission and
        // after completion. The cursor belongs to this writer only.
        for _ in 0..2 {
            assert_eq!(host.checkpoints(&picker).recheck(fresh, None), Ok(false));
            assert_eq!(trial.snapshot(), paused);
            assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
        }
        assert_eq!(picker.submitted.borrow().last(), Some(&index));
    }
    assert_eq!(host.checkpoints(&picker).recheck(fresh, None), Ok(true));
    let complete = trial.snapshot();
    assert!(!complete.rechecking());
    assert_eq!(complete.revision().get(), paused.revision().get() + 1);
    assert_eq!(complete.control_version(), paused.control_version());
    assert_eq!(complete.writers().binding_paused(fresh), Some(true));
    let sealed = host
        .store
        .checkpoint(host.history, &complete)
        .expect("readback")
        .expect("sealed");
    assert_eq!(sealed.format(), picker.format());
    assert_eq!(sealed.binding(), fresh);
    assert_eq!(sealed.serial().get(), 1);
    assert_eq!(sealed.selection(), &files);
    assert_eq!(sealed.stats().last_sample().binding, fresh);
    assert_eq!(sealed.stats().last_sample().downloaded_bytes, 0);
    assert_eq!(sealed.stats().downloaded_bytes(), 5);
    assert_eq!(sealed.stats().ratio(), Some((0, 5)));
    assert!(sealed.stats().is_complete());
    assert_eq!(
        sealed.verified(),
        [
            false,
            expected.contains(&1),
            false,
            false,
            false,
            false,
            true
        ]
    );
    assert_eq!(host.checkpoints(&picker).recheck(fresh, None), Ok(true));
    assert_eq!(host.checkpoints(&picker).capture(fresh), Ok(sealed));
    assert_eq!(trial.snapshot(), complete);
    assert_eq!(&*picker.submitted.borrow(), expected);
    assert_eq!(picker.grants.get(), 1);
    assert_eq!(trial.counts(), (2, 8, 4, 2));
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn a_known_format_rechecks_only_saved_candidates_and_discards_a_bad_piece() {
    handoff("test/1", &[2, 6]);
}

#[test]
fn a_new_format_rechecks_every_selected_piece_once_without_trusting_the_old_bitmap() {
    handoff("test/2", &[1, 2, 6]);
}
