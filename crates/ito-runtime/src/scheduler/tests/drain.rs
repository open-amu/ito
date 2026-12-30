//! Return the file workspace while its parent request is still live.
//! The final profile shutdown and ordinary capacity cannot supply this wake.

use super::{Scheduler, StoreFailure};
use std::{sync::mpsc::sync_channel, thread, time::Duration};

const DEADLINE: Duration = Duration::from_secs(2);

#[test]
fn returning_only_the_drain_slot_wakes_an_already_waiting_retirement() {
    let scheduler = Scheduler::default();
    let owner = scheduler.urgent(1).expect("owner");
    let held = owner.file_drain().expect("workspace");
    let (armed, waiting) = sync_channel(0);
    let (released, wake) = sync_channel(1);

    thread::scope(|scope| {
        let scheduler = &scheduler;
        scope.spawn(move || {
            let other = scheduler.ordinary(1).expect("retirement");
            assert!(matches!(other.file_drain(), Err(StoreFailure::Busy)));
            drop(other);
            let ledger = scheduler.ledger().expect("ledger");
            armed.send(()).expect("arming");
            scheduler
                .wait_for_workspace(ledger, 2 * DEADLINE)
                .expect("wait");
            released.send(()).expect("woke");
        });
        waiting.recv_timeout(DEADLINE).expect("refused");
        // A successful lock proves that the waiter released the ledger.
        assert_eq!(scheduler.usage().expect("ledger").messages, 1);
        drop(held);
        let result = wake.recv_timeout(DEADLINE);
        // End a failed probe without stranding the scoped thread.
        scheduler.0.drained.notify_all();
        assert_eq!(result, Ok(()), "returning the file drain did not signal");
    });
    assert_eq!(scheduler.usage().expect("owner").messages, 1);
    drop(owner);
    assert_eq!(scheduler.usage().expect("returned").messages, 0);
}

#[test]
fn a_return_before_waiting_cannot_strand_a_retirement_or_reserve_a_future_slot() {
    let scheduler = Scheduler::default();
    let request = scheduler.urgent(1).expect("owner");
    let held = request.file_drain().expect("workspace");
    let competitor = scheduler.ordinary(1).expect("competitor");
    assert!(matches!(competitor.file_drain(), Err(StoreFailure::Busy)));
    drop(competitor);
    drop(held);
    let (done, result) = sync_channel(1);
    thread::scope(|scope| {
        scope.spawn(|| {
            done.send(scheduler.wait_for_file_drain(2 * DEADLINE))
                .expect("signal");
        });
        assert_eq!(result.recv_timeout(DEADLINE), Ok(Ok(())));
    });
    let held = request.file_drain().expect("no reservation");
    scheduler
        .wait_for_file_drain(Duration::ZERO)
        .expect("timeout");
    let other = scheduler.urgent(1).expect("other");
    assert!(matches!(other.file_drain(), Err(StoreFailure::Busy)));
    drop(held);
    drop(other.file_drain().expect("returned once"));
}

#[test]
fn a_panicking_borrower_releases_the_single_workspace_without_certifying_shutdown() {
    let scheduler = Scheduler::default();
    let parent = scheduler.urgent(1).expect("owner");
    let unwind = std::panic::catch_unwind(|| {
        let _held = parent.file_drain().expect("workspace");
        panic!("interrupted drain");
    });
    assert!(unwind.is_err());
    let _next = parent.file_drain().expect("returned on unwind");
    assert_eq!(scheduler.usage().expect("parent").messages, 1);
    assert_eq!(scheduler.drain(Duration::ZERO), Ok(false));
}

#[test]
fn sealing_either_shutdown_path_wakes_retirements_but_does_not_release_the_borrower() {
    for inspected in [true, false] {
        let scheduler = Scheduler::default();
        let request = scheduler.ordinary(1).expect("owner");
        let held = request.file_drain().expect("workspace");
        let (armed, waiting) = sync_channel(0);
        let (done, result) = sync_channel(1);
        thread::scope(|scope| {
            scope.spawn(|| {
                let ledger = scheduler.ledger().expect("ledger");
                armed.send(()).expect("ready");
                done.send(scheduler.wait_for_workspace(ledger, 2 * DEADLINE))
                    .expect("signal");
            });
            waiting.recv_timeout(DEADLINE).expect("ready");
            if inspected {
                scheduler
                    .seal_after(|| Ok::<_, StoreFailure>(()))
                    .expect("inspected seal");
            } else {
                scheduler.seal().expect("seal");
            }
            assert_eq!(result.recv_timeout(DEADLINE), Ok(Err(StoreFailure::Closed)));
        });
        drop(held);
        assert_eq!(scheduler.drain(Duration::ZERO), Ok(false));
        drop(request);
        assert_eq!(scheduler.drain(Duration::ZERO), Ok(true));
    }
}
