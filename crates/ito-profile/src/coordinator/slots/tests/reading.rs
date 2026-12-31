//! A task read can fail without invalidating unrelated claims. Close still
//! needs an independently validated writer set, even after a stale admission.

use super::*;
use crate::coordinator::{Coordinator, finish};
use crate::fixture::{TORRENT, unscheduled};
use ito_ports::store::StoreFailure;

fn finished(task_id: TaskId, result: Result<SessionExit, ProfileError>) -> Slot {
    Slot {
        task_id,
        signal: Arc::new(Signal::new()),
        worker: thread::spawn(move || result),
    }
}

#[test]
fn a_busy_task_read_does_not_block_a_sibling_release_and_is_revisited() {
    for failure in [StoreFailure::Busy, StoreFailure::StalePlan] {
        let (_temp, client, first) = unscheduled();
        let shared = &client.shared;
        let key = || client.request().expect("request");
        let (info, sources) = crate::Metainfo::extract(TORRENT).expect("torrent");
        let second = client.create(key(), &info, &sources).expect("sibling");
        for row in [&first, &second] {
            client
                .remove(key(), row.task, row.control_version)
                .expect("remove");
        }
        let mut owner = Coordinator::default();
        assert_eq!(owner.admit(shared, Err(failure.into())), Ok(None));
        assert_eq!(
            owner.admit(shared, shared.delivery_snapshot(second.task)),
            Ok(None)
        );
        assert!(client.task(second.task).expect("sibling").is_released());
        assert!(!client.task(first.task).expect("still owned").is_released());
        assert_eq!(
            owner.admit(shared, shared.delivery_snapshot(first.task)),
            Ok(None)
        );
        assert!(client.task(first.task).expect("retried").is_released());
        shared.stop();
        shared.announcers.join().expect("announcers");
        finish::certify(shared, &mut owner.slots).expect("certified");
    }
}

#[test]
fn removal_before_the_session_first_reads_its_task_returns_the_slot_for_release() {
    use crate::{FileId, fixture::sessions};
    use ito_domain::Creation;
    use ito_ports::files::FileStore;

    let _sessions = sessions();
    let (_temp, client, row) = unscheduled();
    let shared = &client.shared;
    let task = row.task;
    let key = || client.request().expect("request");
    let chosen = client
        .select(
            key(),
            task,
            row.control_version,
            &[FileId::new(1).expect("payload")],
        )
        .expect("queued");
    let ready = shared.delivery_snapshot(task).expect("admission");
    assert_eq!(ready.task.creation(), Creation::Ready);
    let store = &*shared.store;
    let claim = store.manifest(store.history(), task).expect("claim");
    let request = key();
    let receipt = client
        .remove(request, task, chosen.control_version)
        .expect("remove");
    let removed = client.task(task).expect("removed");
    assert_eq!(removed.creation(), Creation::Superseded);
    assert_eq!(removed.execution(), ready.task.execution());
    assert_eq!(removed.last_attempt(), None);
    assert_eq!(removed.revision(), receipt.revision);

    // The coordinator still holds the original Ready snapshot. Only
    // the new session can see the removal before its first registration.
    let mut owner = Coordinator::default();
    assert_eq!(owner.admit(shared, Ok(ready)), Ok(None));
    assert!(owner.slots.active(task));
    let deadline = Instant::now() + Duration::from_secs(5);
    while owner.slots.active(task) && Instant::now() < deadline {
        owner.slots.reap(shared).expect("reap");
        thread::yield_now();
    }
    if owner.slots.active(task) {
        shared.stop();
        owner.slots.join(shared).expect("stop session");
        shared.announcers.join().expect("announcers");
        finish::certify(shared, &mut owner.slots).expect("no writer");
        panic!("superseded task retained its session slot until close");
    }
    assert_eq!(client.task(task), Ok(removed.clone()));
    assert!(store.manifest(store.history(), task) == Ok(claim));
    assert_eq!(
        owner.admit(shared, shared.delivery_snapshot(task)),
        Ok(None)
    );
    let released = removed.release().expect("release projection");
    assert_eq!(client.task(task), Ok(released.clone()));
    assert!(matches!(
        store.manifest(store.history(), task),
        Err(StoreFailure::StalePlan)
    ));
    assert_eq!(
        client.remove(request, task, chosen.control_version),
        Ok(receipt)
    );
    assert_eq!(
        SessionWorker::run(shared, task, &Signal::new()),
        Ok(SessionExit::Finished)
    );
    assert_eq!(client.task(task), Ok(released));
    shared.stop();
    shared.announcers.join().expect("announcers");
    finish::certify(shared, &mut owner.slots).expect("no writer");
}

#[test]
fn a_restore_hold_is_consistent_with_the_task_observed_for_admission() {
    let (_temp, client, row) = unscheduled();
    let shared = &client.shared;
    let mut owner = Coordinator::default();
    let mut held = shared.delivery_snapshot(row.task).expect("snapshot");
    held.recovery_required = true;
    assert_eq!(owner.admit(shared, Ok(held)), Ok(Some(Parked::Survey)));
    assert_eq!(
        client.task_view(row.task).map(crate::status::obstacle),
        Ok(Some(crate::status::Restore))
    );
    assert_eq!(
        owner.admit(shared, shared.delivery_snapshot(row.task)),
        Ok(Some(Parked::NoSelection))
    );
    assert_eq!(
        client.task_view(row.task).map(crate::status::obstacle),
        Ok(Some(crate::status::Selection))
    );
    shared.stop();
    shared.announcers.join().expect("announcers");
    finish::certify(shared, &mut owner.slots).expect("certified");
}

#[test]
fn a_stale_unused_reservation_can_reach_final_certification_during_close() {
    let (_temp, client, row) = unscheduled();
    let shared = &client.shared;
    let mut slots = Slots::default();
    shared.stop();
    shared.announcers.join().expect("announcers");
    for failure in [StoreFailure::Busy, StoreFailure::StalePlan] {
        let slot = finished(row.task, Err(failure.into()));
        assert_eq!(slots.finish(slot, shared, None), Ok(()));
    }
    assert_eq!(finish::certify(shared, &mut slots), Ok(()));
}

#[test]
fn terminal_reads_and_uncertain_outcomes_never_become_clean_exits() {
    let (_temp, client, row) = unscheduled();
    let shared = &client.shared;
    let mut slots = Slots::default();
    for failure in [
        StoreFailure::Corrupt,
        StoreFailure::Closed,
        StoreFailure::WrongEpoch,
    ] {
        assert_eq!(
            Coordinator::default().admit(shared, Err(failure.into())),
            Err(failure.into())
        );
    }
    shared.stop();
    for error in [
        ito_libtorrent::DriverError::Native,
        ito_libtorrent::DriverError::Pending,
    ] {
        let slot = finished(row.task, Err(error.into()));
        assert_eq!(slots.finish(slot, shared, None), Err(error.into()));
    }
    for failure in [
        StoreFailure::Unavailable,
        StoreFailure::OutcomeUnknown,
        StoreFailure::Corrupt,
    ] {
        let slot = finished(row.task, Err(failure.into()));
        assert_eq!(slots.finish(slot, shared, None), Err(failure.into()));
    }
    shared.announcers.join().expect("announcers");
    shared.store.close().expect("store");
    shared.lock.cancel_startup().expect("no driver");
}

#[test]
fn a_stale_result_cannot_excuse_an_unanswered_create() {
    use ito_domain::{CreateAttempt, CreateRejection, RejectionCode};
    use ito_ports::{
        delivery::DeliveryStore,
        files::{FileStore, WriteLease},
        sources::MetainfoStore,
        store::CommitPlan,
    };
    let (_temp, client, row) = unscheduled();
    let shared = &client.shared;
    let store = &*shared.store;
    let history = store.history();
    let root = shared.root().expect("root");
    let current = shared.delivery_snapshot(row.task).expect("ready");
    shared
        .lock
        .register(current.task.execution().session)
        .expect("registration");
    let attempt = CreateAttempt {
        execution: current.task.execution(),
        number: current.next.expect("attempt"),
    };
    let plan = ito_engine::plan_dispatch(&current.task, attempt, current.claim, current.displaced)
        .expect("dispatch");
    let group = store.manifest(history, row.task).expect("manifest");
    let lease = WriteLease::acquire(&*root, group).expect("pin");
    let content = store
        .registration_metainfo(history, attempt.execution)
        .expect("read")
        .expect("registered");
    store
        .dispatch_files(history, plan, &lease, Some(content.content_id()))
        .expect("grant");
    let (_, writer) = lease.into_handle();
    let mut slots = Slots::default();
    shared.stop();
    shared.announcers.join().expect("announcers");
    let stale = ProfileError::Storage(StoreFailure::StalePlan);
    let slot = finished(row.task, Err(stale.clone()));
    assert_eq!(slots.finish(slot, shared, None), Err(stale));
    let error = ito_libtorrent::DriverError::Native;
    let slot = finished(row.task, Ok(SessionExit::Unused(error)));
    assert_eq!(slots.finish(slot, shared, None), Err(error.into()));
    assert_eq!(
        finish::certify(shared, &mut slots),
        Err(ito_runtime::WorkerError::RecoveryRequired.into())
    );
    drop(writer);
    let refused = CreateRejection {
        attempt,
        reason: RejectionCode::new(1).expect("refusal"),
    };
    let rejected =
        CommitPlan::reject(&shared.task(row.task).expect("pending"), refused).expect("rejected");
    shared
        .store
        .persist(history, rejected, None)
        .expect("definitive refusal");
    shared
        .lock
        .retire(attempt.execution.session)
        .expect("returned registration");
    finish::certify(shared, &mut slots).expect("no writer");
}

#[cfg(unix)]
#[test]
fn a_missing_root_before_the_grant_leaves_the_attempt_unused_and_allows_close() {
    use crate::{
        FileId,
        coordinator::{Signal, Slots, finish},
        fixture,
        fixture::eventually,
        session::SessionWorker,
    };
    use std::fs;
    let _sessions = fixture::sessions();
    let (temp, app, row) = fixture::unscheduled();
    let task = row.task;
    app.select(
        app.request().expect("key"),
        task,
        row.control_version,
        &[FileId::new(1).expect("payload")],
    )
    .expect("queued");
    let before = app.task(task).expect("ready");
    assert_eq!(before.creation(), ito_domain::Creation::Ready);
    assert_eq!(before.last_attempt(), None);
    let shared = &app.shared;
    let root = temp.path().join("output");
    let moved = temp.path().join("elsewhere");
    fs::rename(&root, &moved).expect("move before dispatch");
    let result = std::thread::scope(|scope| {
        let worker = scope.spawn(|| SessionWorker::run(shared, task, &Signal::new()));
        eventually(|| {
            worker.is_finished()
                || app.task_view(task).map(crate::status::obstacle)
                    == Ok(Some(crate::status::Files))
        });
        shared.stop();
        worker.join().expect("joined")
    });
    assert_eq!(shared.task(task), Ok(before));
    fs::rename(moved, root).expect("return original root");
    shared.announcers.join().expect("announcers");
    finish::certify(shared, &mut Slots::default()).expect("no writer started");
    assert_eq!(result, Ok(SessionExit::Finished));
}
