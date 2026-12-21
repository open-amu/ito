//! A profile coalesces progress across workers, but never delays a pause.
//! All deadlines here are driven by the same manual monotonic clock.

use super::*;
use ito_domain::Desired;
use ito_ports::{checkpoint::Checkpoint, clock::MonotonicClock};
use ito_runtime::{Checkpoints, Periodic};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

#[path = "periodic/wal.rs"]
mod wal;

#[derive(Default)]
struct Clock(AtomicU64);

impl Clock {
    fn set(&self, ms: u64) {
        self.0.store(ms, Ordering::SeqCst);
    }
}

impl MonotonicClock for Clock {
    fn elapsed(&self) -> Duration {
        Duration::from_millis(self.0.load(Ordering::SeqCst))
    }
}

fn tick(trial: &Trial, driver: &Observer<'_>, clock: &Clock) -> Result<Periodic, WorkerError> {
    let h = &trial.host;
    Checkpoints::new(h.store.as_ref(), h.history, driver, &h.scheduler, clock)
        .periodic(trial.binding)
}

fn sample(trial: &Trial, driver: &Observer<'_>, clock: &Clock) -> Checkpoint {
    let Periodic::Captured(saved) = tick(trial, driver, clock).expect("inspection") else {
        panic!("sample was due");
    };
    saved
}

#[test]
fn changes_coalesce_across_workers_and_a_pause_flushes_inside_the_same_interval() {
    let t = installed();
    let initial = t.snapshot();
    let clock = Clock::default();
    let driver = Observer::new(&t);
    let first = sample(&t, &driver, &clock);
    let after = t.snapshot();
    assert_eq!(after.desired(), Desired::Run);
    assert_eq!(after.control_version(), initial.control_version());
    assert_eq!(after.revision().get(), initial.revision().get() + 1);
    assert_eq!(after.writers().binding_paused(t.binding), Some(false));
    clock.set(29_999);
    assert_eq!(
        tick(&t, &driver, &clock),
        Ok(Periodic::Deferred(Duration::from_millis(1)))
    );
    clock.set(30_000);
    assert_eq!(sample(&t, &driver, &clock), first);
    assert_eq!(after, t.snapshot());
    assert_eq!(driver.calls(), 2);
    pause(&t);
    assert_eq!(
        t.host.controls(&t.driver).drive(t.binding),
        Ok(Progress::Applied)
    );
    driver.downloaded.set(8);
    clock.set(30_001);
    let h = &t.host;
    let worker = Checkpoints::new(h.store.as_ref(), h.history, &driver, &h.scheduler, &clock);
    let last = worker
        .capture(t.binding)
        .expect("explicit pause bypasses cadence");
    assert_eq!(last.serial().get(), 2);
    assert_eq!(last.stats().downloaded_bytes(), 8);
    assert_eq!(t.snapshot().desired(), Desired::Paused);
    clock.set(60_000);
    assert_eq!(
        worker.periodic(t.binding),
        Err(WorkerError::Planning(PlanError::Domain(
            DomainError::NotReady
        )))
    );
    assert_eq!(driver.calls(), 3);
    assert_eq!(h.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn an_inflight_sample_rejects_reentry_and_disk_contention_uses_a_short_retry() {
    let t = installed();
    let clock = Clock::default();
    let driver = Observer::new(&t);
    driver.intercept(|t| {
        let other = Observer::new(t);
        assert_eq!(
            tick(t, &other, &Clock::default()),
            Err(WorkerError::Storage(StoreFailure::Busy))
        );
        assert_eq!(other.calls(), 0);
    });
    driver.failure.set(Some(StoreFailure::Busy));
    let before = t.snapshot();
    assert_eq!(
        tick(&t, &driver, &clock),
        Err(WorkerError::Storage(StoreFailure::Busy))
    );
    assert_eq!(before, t.snapshot());
    clock.set(999);
    assert_eq!(
        tick(&t, &driver, &clock),
        Ok(Periodic::Deferred(Duration::from_millis(1)))
    );
    clock.set(1_000);
    let first = sample(&t, &driver, &clock);
    assert_eq!(first.serial().get(), 1);
    assert_eq!(driver.calls(), 2);
    assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn an_unknown_commit_holds_the_full_window_and_another_binding_can_still_sample() {
    let t = installed();
    let (_writer, other) = budget::another_task(&t);
    let clock = Clock::default();
    let driver = Observer::new(&t);
    driver.failure.set(Some(StoreFailure::OutcomeUnknown));
    assert_eq!(
        tick(&t, &driver, &clock),
        Err(WorkerError::Storage(StoreFailure::OutcomeUnknown))
    );
    clock.set(1_000);
    assert_eq!(
        tick(&t, &driver, &clock),
        Ok(Periodic::Deferred(Duration::from_secs(29)))
    );
    let independent = Observer::for_binding(&t, other);
    let h = &t.host;
    let worker = Checkpoints::new(
        h.store.as_ref(),
        h.history,
        &independent,
        &h.scheduler,
        &clock,
    );
    assert!(matches!(worker.periodic(other), Ok(Periodic::Captured(_))));
    clock.set(30_000);
    assert_eq!(sample(&t, &driver, &clock).serial().get(), 1);
    assert_eq!(independent.calls(), 1);
    assert_eq!(driver.calls(), 2);
    assert_eq!(h.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn removal_between_the_running_flush_and_commit_never_publishes_the_old_sample() {
    let t = installed();
    let driver = Observer::new(&t);
    let before = t.snapshot();
    driver.intercept(remove);
    assert_eq!(
        tick(&t, &driver, &Clock::default()),
        Err(WorkerError::Storage(StoreFailure::StalePlan))
    );
    let removed = t.snapshot();
    assert_eq!(removed.desired(), Desired::Removed);
    assert_eq!(removed.revision().get(), before.revision().get() + 1);
    assert_eq!(removed.checkpoint_serial(), None);
    assert_eq!(driver.calls(), 1);
    assert_eq!(t.host.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn a_full_cadence_table_never_evicts_an_unexpired_binding() {
    use ito_runtime::scheduler::{Limits, Scheduler};
    let t = installed();
    let (_writer, second) = budget::another_task(&t);
    let limits = Limits::new(
        Capacity {
            messages: 2,
            bytes: 8 << 20,
        },
        Capacity {
            messages: 1,
            bytes: 512 << 10,
        },
        2,
    )
    .expect("two identities");
    let scheduler = Scheduler::new(limits);
    let h = &t.host;
    let clock = Clock::default();
    let driver = Observer::new(&t);
    let worker = Checkpoints::new(h.store.as_ref(), h.history, &driver, &scheduler, &clock);
    let other = Observer::for_binding(&t, second);
    let independent = Checkpoints::new(h.store.as_ref(), h.history, &other, &scheduler, &clock);
    assert!(matches!(
        worker.periodic(t.binding),
        Ok(Periodic::Captured(_))
    ));
    assert!(matches!(
        independent.periodic(second),
        Ok(Periodic::Captured(_))
    ));
    let unregistered = Binding {
        id: BindingId::new(88).expect("unregistered"),
        ..second
    };
    assert_eq!(
        worker.periodic(unregistered),
        Err(WorkerError::Storage(StoreFailure::Busy))
    );
    clock.set(29_999);
    assert_eq!(
        worker.periodic(t.binding),
        Ok(Periodic::Deferred(Duration::from_millis(1)))
    );
    clock.set(30_000);
    assert!(matches!(
        worker.periodic(t.binding),
        Ok(Periodic::Captured(_))
    ));
    assert_eq!(driver.calls(), 2);
    assert_eq!(other.calls(), 1);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}
