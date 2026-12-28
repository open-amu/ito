//! Replay must report the completion of each seal, even after a later seal
//! replaced it. A snapshot must retain the answer after replay expires.

use super::*;
use ito_domain::Completion;
use ito_ports::watch::{Filter, Retention};
use ito_runtime::{ServiceError, Watch};
use std::num::NonZeroU16;

#[test]
fn a_disconnected_client_recovers_completion_by_cursor_or_by_snapshot_after_expiry() {
    let trial = installed();
    pause(&trial);
    let host = &trial.host;
    assert_eq!(
        host.controls(&trial.driver).drive(trial.binding),
        Ok(Progress::Applied)
    );
    let initial = trial.snapshot();
    let totals = trial.db.totals();
    let watch = Watch::new(host.store.as_ref());
    let scope = trial.client.scope;
    let view = || {
        watch
            .snapshot(scope, Filter::Task(initial.execution().task))
            .expect("snapshot")
            .into_view(scope)
            .expect("one task")
    };
    let mut local = view();
    let old = local.cursor();
    assert_eq!(local.rows()[0].completion, None);
    let mut pending = watch
        .subscribe(scope, old, NonZeroU16::MAX)
        .expect("first connection");

    // File 7 covers pieces 1 and 2. The last seal adds piece 0 only.
    let changes = [
        ([false, true, false], Completion::Incomplete),
        ([false, true, true], Completion::WantedOnly),
        ([true, true, true], Completion::AllVerified),
    ];
    let driver = Observer::new(&trial);
    let worker = host.checkpoints(&driver);
    for (verified, expected) in changes {
        driver.sharing.verified.set(Some(verified));
        worker.capture(trial.binding).expect("seal");
        assert_eq!(trial.snapshot().completion(), Some(expected));
    }
    let settled = trial.snapshot();
    worker.capture(trial.binding).expect("unchanged sample");
    assert_eq!(driver.calls(), 4);
    assert_eq!(trial.snapshot(), settled);
    assert_eq!(settled.control_version(), initial.control_version());
    assert_eq!(settled.revision().get(), initial.revision().get() + 3);
    let mut expected = totals;
    expected.events += 3;
    assert_eq!(trial.db.totals(), expected);

    let unacknowledged = pending
        .next_batch(scope, Duration::ZERO)
        .expect("poll")
        .expect("seals");
    assert_eq!(unacknowledged.changes().len(), 3);
    assert_eq!(pending.last_applied(), old);
    pending.close();
    let mut resumed = watch
        .subscribe(scope, old, NonZeroU16::MIN)
        .expect("reconnect at the last acknowledgement");
    for (index, (_, expected)) in changes.into_iter().enumerate() {
        let batch = resumed
            .next_batch(scope, Duration::ZERO)
            .expect("poll")
            .expect("one historical seal");
        assert_eq!(batch.changes().len(), 1);
        let change = &batch.changes()[0];
        assert_eq!(change.completion, Some(expected));
        assert_eq!(change.sequence.get(), old.scanned() + index as u64 + 1);
        assert_eq!(
            change.revision.get(),
            initial.revision().get() + index as u64 + 1
        );
        local.apply(batch).expect("apply");
        resumed.acknowledge(scope, local.cursor()).expect("save");
    }
    assert!(
        resumed
            .next_batch(scope, Duration::ZERO)
            .expect("caught up")
            .is_none()
    );
    resumed.close();
    assert_eq!(local, view());

    let policy = Retention {
        seconds: 0,
        bytes: 0,
    };
    let pruned = watch.prune(host.history, policy).expect("expire the log");
    assert_eq!(pruned.retained_after, local.cursor().scanned());
    expected.events = 0;
    assert_eq!(trial.db.totals(), expected);
    assert_eq!(
        watch.subscribe(scope, old, NonZeroU16::MIN).err(),
        Some(ServiceError::Storage(StoreFailure::CursorExpired))
    );
    let fresh = view();
    assert_eq!(fresh.rows()[0].completion, Some(Completion::AllVerified));
    assert_eq!(fresh, local);
}

#[test]
fn only_a_new_complete_observation_forces_a_running_seal_inside_the_periodic_interval() {
    use ito_runtime::{Checkpoints, Periodic};
    let trial = installed();
    let host = &trial.host;
    let driver = Observer::new(&trial);
    let clock = Clock::default();
    let worker = Checkpoints::new(
        host.store.as_ref(),
        host.history,
        &driver,
        &host.scheduler,
        &clock,
    );
    let binding = trial.binding;
    driver.sharing.verified.set(Some([false, true, false]));
    assert!(matches!(
        worker.periodic(binding),
        Ok(Periodic::Captured(_))
    ));
    let partial = trial.snapshot();
    assert_eq!(partial.completion(), Some(Completion::Incomplete));
    assert_eq!(
        worker.record_completion(binding),
        Ok(Completion::Incomplete)
    );
    assert_eq!(driver.calls(), 2);
    assert_eq!(partial, trial.snapshot());

    driver.sharing.verified.set(Some([false, true, true]));
    clock.set(1);
    assert_eq!(
        worker.record_completion(binding),
        Ok(Completion::WantedOnly)
    );
    let done = trial.snapshot();
    assert_eq!(done.completion(), Some(Completion::WantedOnly));
    assert_eq!(done.revision().get(), partial.revision().get() + 1);
    assert_eq!(driver.calls(), 4);
    assert_eq!(
        worker.record_completion(binding),
        Ok(Completion::WantedOnly)
    );
    assert_eq!(driver.calls(), 5);
    assert_eq!(
        worker.periodic(binding),
        Ok(Periodic::Deferred(Duration::from_millis(29_999)))
    );
    assert_eq!(trial.snapshot(), done);
}
