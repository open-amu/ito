//! Removal and a pending selection both invalidate a stale restart.
//! The original writer keeps its claim until a verified stop.

use super::*;
use crate::{AddReceipt, Driver, FileId, ProfileClient, coordinator::Coordinator, fixture};
use ito_domain::Desired;
use ito_ports::{
    control::Progress, files::FileStore, recovery::RecoverySurvey, store::StoreFailure,
};
use ito_runtime::{Checkpoints, Controls, Delivery, Periodic};

#[test]
fn removal_before_restart_returns_the_slot_and_keeps_the_claim_without_exit_proof() {
    change_before_restart(false, |client, selected| {
        client
            .remove(selected.task, Some(selected.control_version))
            .expect("remove before registration")
    });
}

#[test]
fn a_pending_selection_before_restart_requires_exit_proof_too() {
    change_before_restart(false, |client, selected| {
        client
            .select(
                selected.task,
                Some(selected.control_version),
                &[FileId::new(1).expect("other member")],
            )
            .expect("reselect before registration")
    });
}

#[test]
fn shutdown_after_a_superseded_restart_reports_the_missing_writer_proof() {
    change_before_restart(true, |client, selected| {
        client
            .remove(selected.task, Some(selected.control_version))
            .expect("remove")
    });
}

fn change_before_restart(
    close: bool,
    change: impl FnOnce(&ProfileClient, AddReceipt) -> crate::ControlVersion,
) {
    let _sessions = fixture::sessions();
    let (_temp, client, _) = fixture::unscheduled();
    let shared = &client.shared;
    let selected = fixture::add(&client, 2);
    let task = selected.task;
    let store = &*shared.store;
    let history = store.history();
    let root = shared.output(task).expect("root").root;
    let queued = client.task(task).expect("queued");
    let session = queued.execution().session;
    shared.lock.register(session).expect("original session");
    let original = Driver::new(
        session,
        history,
        queued.download(),
        queued.latest_selection().expect("choice").manifest_id,
        fixture::TORRENT.to_vec(),
        64,
    )
    .expect("original writer");
    Delivery::new(store, history, &original, &shared.scheduler)
        .dispatch_files(task, &*root)
        .expect("dispatch");
    let current = client.task(task).expect("bound");
    let binding = current.writers().bindings().next().expect("binding");
    fixture::eventually(|| {
        let status = original.pump(binding).expect("check");
        status.checked && status.idle
    });
    let controls = Controls::new(store, history, &original, &shared.scheduler);
    fixture::eventually(|| {
        controls.drive_selection(binding, &*root).expect("choose") == Progress::Applied
    });
    let sample = Checkpoints::new(store, history, &original, &shared.scheduler, &shared.clock)
        .periodic(binding)
        .expect("capture");
    assert!(matches!(sample, Periodic::Captured(_)));
    let running = shared.delivery_snapshot(task).expect("admission");
    assert!(running.task.checkpoint_serial().is_some());
    assert!(
        shared
            .lock
            .after_execution_exit(history, running.task.execution())
            .is_none()
    );
    let claim = store.manifest(history, task).expect("claim");
    // A skipped replacement must not release the original writer's share.
    let caps = crate::NetworkCapabilities::ALL;
    let policy = crate::NetworkSettings::new(
        [
            crate::NetworkCapability::OutboundTcp,
            crate::NetworkCapability::HttpTracker,
        ]
        .into(),
        crate::NetworkLimits::new(Some(16), Some(8192), Some(8192)).expect("limits"),
    )
    .expect("policy");
    let mut sibling = binding;
    sibling.attempt.execution.task = crate::TaskId::new(task.get() + 1).expect("sibling");
    sibling.attempt.execution.session.epoch =
        ito_domain::InstanceEpoch::new(binding.attempt.execution.session.epoch.get() + 1)
            .expect("other");
    for writer in [binding, sibling] {
        shared
            .configuring()
            .expect("members")
            .enter(writer, caps, Instant::now())
            .expect("present");
    }
    let shares = || shared.configuring().expect("members").divisor(policy).get();
    assert_eq!(shares(), 2);
    if close {
        // While the checkpoint is eligible, a stale worker is not known
        // to have skipped its original registration.
        assert_eq!(
            finish::check_reservation(shared, task, StoreFailure::StalePlan.into()),
            Err(StoreFailure::StalePlan.into())
        );
    }
    let key = crate::fixture::next_window(&client);
    let control_version = change(&client, selected);
    let receipt = crate::fixture::receipt(&client, key).expect("receipt");
    assert_eq!(receipt.control_version, control_version);
    let edited = client.task(task).expect("edited");
    assert_eq!(edited.revision(), receipt.revision);
    if edited.desired() != Desired::Removed {
        assert_ne!(edited.confirmed_selection(), edited.latest_selection());
    }

    // The stored checkpoint permits admission of the running snapshot.
    // It cannot authorize a restart once the edit has committed.
    let mut owner = Coordinator::default();
    assert_eq!(owner.admit(shared, Ok(running)), Ok(None));
    assert!(owner.slots.active(task));
    if close {
        shared.stop();
        let joined = owner.slots.join(shared);
        let settled = joined.and_then(|()| finish::certify(shared, &mut owner.slots));
        // Compare the worker that observes removal on entry with the one
        // whose reservation is superseded between its two snapshot reads.
        let stale = finish::check_reservation(shared, task, StoreFailure::StalePlan.into())
            .and_then(|()| finish::certify(shared, &mut owner.slots));
        for error in [
            ProfileError::Storage(StoreFailure::Busy),
            ProfileError::Driver(ito_libtorrent::DriverError::Native),
        ] {
            assert_eq!(
                finish::check_reservation(shared, task, error.clone()),
                Err(error)
            );
        }
        assert_eq!(shares(), 2);
        assert_eq!(shared.task(task), Ok(edited.clone()));
        assert!(store.manifest(history, task) == Ok(claim));
        assert_eq!(shared.files(&root).release(task), Ok(false));
        fixture::eventually(|| {
            controls.drive(binding).expect("original stop") == Progress::Drained
        });
        original.close().expect("join");
        shared.lock.retire(session).expect("retire");
        shared.announcers.join().expect("announcers");
        assert_eq!(settled, Err(StoreFailure::UnmatchedBinding.into()));
        assert_eq!(stale, settled);
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while owner.slots.active(task) && Instant::now() < deadline {
        owner.slots.reap(shared).expect("reap");
        thread::yield_now();
    }
    let stalled = owner.slots.active(task);
    let retained = shares();
    if !stalled {
        assert_eq!(shared.task(task), Ok(edited.clone()));
        assert_eq!(
            owner.admit(shared, shared.delivery_snapshot(task)),
            Ok(Some(Parked::ExitRequired))
        );
        assert!(store.manifest(history, task) == Ok(claim));
        assert_eq!(shared.files(&root).release(task), Ok(false));
    }
    if edited.desired() != Desired::Removed {
        client
            .remove(task, Some(receipt.control_version))
            .expect("remove for cleanup");
    }
    if stalled {
        shared.stop();
        assert_eq!(
            owner.slots.join(shared),
            Err(StoreFailure::StalePlan.into())
        );
    }
    fixture::eventually(|| controls.drive(binding).expect("original stop") == Progress::Drained);
    original.close().expect("join");
    shared.lock.retire(session).expect("retire");
    assert_eq!(
        owner.admit(shared, shared.delivery_snapshot(task)),
        Ok(None)
    );
    assert!(shared.task(task).expect("released").is_released());
    shared.stop();
    shared.announcers.join().expect("announcers");
    finish::certify(shared, &mut owner.slots).expect("certify");
    assert_eq!(
        retained, 2,
        "only the original driver's exit can release its network share"
    );
    assert!(
        !stalled,
        "edited binding without exit proof held a restart slot"
    );
}

#[test]
fn a_full_native_table_before_dispatch_allows_clean_close_after_the_worker_exits() {
    let _sessions = fixture::sessions();
    let (_temp, app, _) = fixture::unscheduled();
    let shared = &app.shared;
    let store = &*shared.store;
    let history = store.history();
    let mut other = Vec::new();
    // Other reservations own all native slots without dispatching a writer.
    for _ in 0..8 {
        let row = fixture::add(&app, 1);
        let queued = app.task(row.task).expect("queued");
        other.push(
            Driver::new(
                queued.execution().session,
                history,
                queued.download(),
                queued.latest_selection().expect("choice").manifest_id,
                fixture::TORRENT.to_vec(),
                64,
            )
            .expect("reserve"),
        );
    }
    let task = fixture::add(&app, 1).task;
    let before = app.task(task).expect("unstarted");
    let claim = store.manifest(history, task).expect("claim");
    let mut slots = Slots::default();
    slots.spawn(shared, task).expect("start");
    // The failed registration has already returned. Closing wins only
    // when the coordinator joins this worker before the next scan.
    fixture::eventually(|| slots.active[&task.get()].worker.is_finished());
    for owner in other {
        owner.close().expect("retire unused reservation");
    }
    shared.stop();
    let joined = slots.join(shared);
    shared.announcers.join().expect("announcers");
    assert_eq!(shared.task(task), Ok(before));
    assert!(store.manifest(history, task) == Ok(claim));
    assert_eq!(joined, Ok(()), "unused reservation prevented shutdown");
    finish::certify(shared, &mut slots).expect("no active writer");
}
