//! Verify the physical gate on both sides of a managed policy edit
//! and inspect late grants after completing a new selection.

use super::*;

mod continuity;

#[test]
fn withdrawing_a_route_expires_uploads_before_the_tracker_authenticates() {
    use crate::{Filter, ListUpdate, UploadState};

    active(|app, worker, _, current| {
        let shared = &app.shared;
        let id = worker.task_id;
        // Start after the earlier restriction report and hold back
        // authentication on a fresh list while the real gate is open.
        shared.parking.recent().forget(id);
        let updates = app.subscribe(Filter::Task(id)).expect("updates");
        let Some(ListUpdate::Full(initial)) = updates.next(Duration::ZERO).expect("initial") else {
            panic!("full");
        };
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].status.sharing.state, UploadState::Pending);
        worker.network.announcements = Arc::default();
        shared.parking.set(&current, worker.report(&current, false));
        let before = app.task_view(id).expect("open gate");
        assert_eq!(before.status.network, None);
        assert_eq!(before.status.discovery, Discovery::Off);
        assert_eq!(before.status.sharing.state, UploadState::Active);
        assert!(before.status.sharing.totals.is_some());

        // The worker has no chance to replace the old observation.
        let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
        let closed = network
            .configure(
                &network.policy().expect("prior"),
                NetworkSettings::CLOSED,
                Default::default(),
            )
            .expect("withdraw");
        *shared.network.lock().expect("publication") = Some(closed);
        let direct = app.task_view(id).expect("closed");
        let Some(ListUpdate::Changed(changed)) = updates.next(Duration::ZERO).expect("changes")
        else {
            panic!("changed");
        };
        let fresh = app.subscribe(Filter::Task(id)).expect("fresh");
        let Some(ListUpdate::Full(full)) = fresh.next(Duration::ZERO).expect("snapshot") else {
            panic!("full");
        };
        assert_eq!(changed.len(), 1);
        assert_eq!(full.len(), 1);
        for view in [&direct, &changed[0], &full[0]] {
            assert_eq!(view.record, before.record);
            assert_eq!(view.status.network, None);
            assert_eq!(view.status.discovery, Discovery::Off);
            assert_eq!(view.status.sharing.state, UploadState::Pending);
            assert_eq!(view.status.activity, Activity::Starting);
            assert_eq!(view.status.sharing.totals, before.status.sharing.totals);
        }
    });
}

#[test]
fn a_no_op_keeps_the_gate_but_a_real_edit_closes_the_registered_writer() {
    active(|app, worker, binding, current| {
        let id = worker.task_id;
        let shared = &app.shared;
        let current_version = current.control_version();
        let grant = shared
            .store
            .sharing_status(shared.store.history(), &current)
            .expect("policy")
            .latest
            .expect("active");
        shared
            .playback
            .register(id, Arc::clone(worker.driver))
            .expect("register");
        assert_eq!(
            app.configure_task(
                id,
                crate::TaskEdit::Sharing(during()),
                Some(current_version)
            ),
            Ok(current_version)
        );
        assert!(
            worker
                .driver
                .swarm(binding)
                .expect("unchanged")
                .upload_enabled
        );
        let next = app
            .configure_task(
                id,
                crate::TaskEdit::Sharing(SharingPolicy::Disabled),
                Some(current_version),
            )
            .expect("disable");
        assert_ne!(next, current_version);
        assert!(
            !worker
                .driver
                .swarm(binding)
                .expect("withdrawn")
                .upload_enabled
        );
        assert_eq!(worker.driver.share(grant), Ok(SharingReply::Stopped));
        let edited = app.task(id).expect("current");
        worker.sharing = None;
        worker
            .act(DriveAction::Sharing, &edited, Some(binding))
            .expect("inspect");
        assert_eq!(worker.sharing, Some(SharingReply::Stopped));
        assert_eq!(app.task(id), Ok(edited));
    });
}

#[test]
fn a_commit_without_local_withdrawal_must_still_drain_the_old_gate() {
    active(|app, worker, binding, current| {
        // The isolated worker has no live registration in Readers. The
        // command reaches storage but cannot touch this writer's gate.
        let id = worker.task_id;
        app.configure_task(
            id,
            crate::TaskEdit::Sharing(SharingPolicy::Disabled),
            Some(current.control_version()),
        )
        .expect("commit only");
        let edited = app.task(id).expect("disabled");
        worker.sharing = None;
        assert!(
            worker
                .driver
                .swarm(binding)
                .expect("still open")
                .upload_enabled
        );
        worker
            .act(DriveAction::Sharing, &edited, Some(binding))
            .expect("withdraw");
        assert_eq!(worker.sharing, Some(SharingReply::Pending));
        assert!(!worker.driver.swarm(binding).expect("closed").upload_enabled);
        worker
            .act(DriveAction::Sharing, &edited, Some(binding))
            .expect("drain");
        assert_eq!(worker.sharing, Some(SharingReply::Stopped));
        assert_eq!(app.task(id), Ok(edited));
    });
}

#[test]
fn manual_stop_persists_a_new_stopped_serial_on_the_same_picker() {
    active(|app, worker, binding, current| {
        let store = &*app.shared.store;
        let grant = store
            .sharing_status(store.history(), &current)
            .expect("policy")
            .latest
            .expect("active");
        let id = worker.task_id;
        app.shared
            .playback
            .register(id, Arc::clone(worker.driver))
            .expect("register");
        let stop = SharingPolicy::DuringDownload(SharingGoal::MANUAL_STOP);
        app.configure_task(
            id,
            crate::TaskEdit::Sharing(stop),
            Some(current.control_version()),
        )
        .expect("stop");
        assert!(!worker.driver.swarm(binding).expect("edit").upload_enabled);
        worker.sharing = None;
        open(app, worker, binding);
        eventually(|| {
            let task = app.task(worker.task_id).expect("progress");
            worker.observe(&task, binding).expect("observe");
            worker
                .turn(DriveAction::Sharing, &task, Some(binding), false)
                .expect("share");
            worker.sharing == Some(SharingReply::Stopped)
        });
        let finished = app.task(worker.task_id).expect("finished");
        assert_eq!(
            finished.confirmed_selection(),
            current.confirmed_selection()
        );
        assert_eq!(finished.completion(), Some(Completion::Incomplete));
        let end = store
            .sharing_status(store.history(), &finished)
            .expect("stopped")
            .latest
            .expect("new grant");
        assert!(!end.enabled());
        assert!(end.serial().get() > grant.serial().get());
        assert_eq!(worker.sharing, Some(SharingReply::Stopped));
        assert!(!worker.driver.swarm(binding).expect("closed").upload_enabled);
        assert_eq!(worker.driver.share(grant), Err(StoreFailure::StalePlan));
    });
}

#[test]
fn completing_the_new_selection_cannot_keep_an_upload_grant_or_obtain_a_new_one() {
    active(|app, worker, binding, current| {
        let store = &*app.shared.store;
        let grant = store
            .sharing_status(store.history(), &current)
            .expect("policy")
            .latest
            .expect("active");
        let id = worker.task_id;
        app.select(
            id,
            Some(current.control_version()),
            &[crate::FileId::new(1).expect("empty")],
        )
        .expect("select");
        restrict(app, worker, binding);
        select(worker, binding);
        let sealed = worker
            .checkpoints
            .record_completion(binding)
            .expect("completed");
        assert_eq!(sealed.progress.completion(), Completion::WantedOnly);
        let finished = app.task(id).expect("finished");
        assert_eq!(finished.completion(), Some(Completion::WantedOnly));
        assert!(finished.checkpoint_serial().expect("sealed").get() > grant.serial().get());
        worker
            .turn(DriveAction::Sharing, &finished, Some(binding), false)
            .expect("inspect");
        assert_eq!(worker.sharing, Some(SharingReply::Stopped));
        assert!(!worker.driver.swarm(binding).expect("closed").upload_enabled);
        assert_eq!(worker.driver.share(grant), Err(StoreFailure::StalePlan));
        assert!(
            store
                .sharing_status(store.history(), &finished)
                .expect("policy")
                .latest
                .is_none()
        );
    });
}

fn active(run: impl FnOnce(&ProfileClient, &mut SessionWorker<'_>, Binding, Task)) {
    let _sessions = sessions();
    let (_temp, app, _) = unscheduled();
    let id = add(&app, 2).task;
    app.configure_task(id, crate::TaskEdit::Sharing(during()), None)
        .expect("configure");
    writer(&app, id, |worker, binding| {
        select(worker, binding);
        worker.checkpoints.periodic(binding).expect("seal");
        open(&app, worker, binding);
        eventually(|| {
            worker
                .turn(
                    DriveAction::Sharing,
                    &app.task(id).expect("current"),
                    Some(binding),
                    false,
                )
                .expect("sharing");
            worker.sharing == Some(SharingReply::Active)
        });
        assert!(worker.driver.swarm(binding).expect("open").upload_enabled);
        run(&app, worker, binding, app.task(id).expect("active"));
    });
    app.shared.stop();
    app.shared.announcers.join().expect("join");
}
