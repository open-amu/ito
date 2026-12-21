//! The same scheduler may serve several endpoints. No lock may span
//! a preflight or an admission, even when one calls back into the other.

use super::*;

#[test]
fn only_the_last_executing_grant_unblocks_preflight() {
    let scheduler = Scheduler::default();
    let other = scheduler.clone();
    let first = scheduler.begin_admission().expect("first");
    let second = other.begin_admission().expect("second");
    let check = || scheduler.seal_after(|| Ok::<_, StoreFailure>(()));
    assert_eq!(check(), Err(StoreFailure::Busy));
    drop(first);
    assert_eq!(check(), Err(StoreFailure::Busy));
    drop(second);
    assert_eq!(check(), Ok(()));
    assert_eq!(other.begin_admission().err(), Some(StoreFailure::Closed));
    assert_eq!(check(), Err(StoreFailure::Closed));
}

#[test]
fn an_overlapping_grant_keeps_the_profile_open_even_if_it_finishes_before_the_seal() {
    let scheduler = Scheduler::default();
    let mut active = None;
    let result = scheduler.seal_after(|| {
        active = Some(scheduler.begin_admission()?);
        Ok::<_, StoreFailure>(())
    });
    assert_eq!(result, Err(StoreFailure::Busy));
    drop(active);
    let result = scheduler.seal_after(|| {
        drop(scheduler.begin_admission()?);
        Ok::<_, StoreFailure>(())
    });
    assert_eq!(result, Err(StoreFailure::Busy));
    assert_eq!(scheduler.seal_after(|| Ok::<_, StoreFailure>(())), Ok(()));
}

#[test]
fn a_failed_preflight_or_unwinding_grant_preserves_the_original_open_profile() {
    let scheduler = Scheduler::default();
    let result = scheduler.seal_after(|| Err(StoreFailure::UnmatchedBinding));
    assert_eq!(result, Err(StoreFailure::UnmatchedBinding));
    let interrupted = std::panic::catch_unwind(|| {
        let _grant = scheduler.begin_admission().expect("still open");
        panic!("simulated host unwind");
    });
    assert!(interrupted.is_err());
    assert_eq!(scheduler.seal_after(|| Ok::<_, StoreFailure>(())), Ok(()));
}

#[test]
fn the_admission_counter_never_wraps_or_strands_a_reservation() {
    let scheduler = Scheduler::default();
    scheduler.ledger().expect("ledger").admissions.started = u64::MAX - 1;
    drop(scheduler.begin_admission().expect("last grant"));
    assert_eq!(
        scheduler.begin_admission().err(),
        Some(StoreFailure::OutOfRange)
    );
    assert_eq!(scheduler.seal_after(|| Ok::<_, StoreFailure>(())), Ok(()));
}
