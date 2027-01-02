//! Drive the real picker one operation at a time so a speculative send
//! grant cannot be hidden by the next successful network review.

use super::*;
use ito_domain::{SharingGoal, SharingPolicy};
use ito_ports::sharing::{SharingDriver, SharingReply, SharingStore};

mod managed;

fn during() -> SharingPolicy {
    SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS)
}

fn open(app: &ProfileClient, worker: &mut SessionWorker<'_>, binding: Binding) {
    let shared = &app.shared;
    let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
    let current = app.task(worker.task_id).expect("current");
    let policy = network
        .configure_shared(
            &network.policy().expect("prior"),
            NetworkSettings::new(
                [
                    NetworkCapability::OutboundTcp,
                    NetworkCapability::HttpTracker,
                ]
                .into(),
                NetworkLimits::new(Some(8), Some(65_536), Some(8192)).expect("budget"),
            )
            .expect("transport"),
            Default::default(),
            std::num::NonZeroU8::MIN,
        )
        .expect("confirm");
    *shared.network.lock().expect("policy") = Some(policy);
    restrict(app, worker, binding);
    assert_eq!(worker.network.review.map(|row| row.1), Some(Review::Open));
    eventually(|| {
        worker
            .network_turn(&current, binding, DriveAction::Network)
            .expect("start");
        worker.network.started.is_some()
    });
    worker.observe(&current, binding).expect("observe");
}

#[test]
fn a_download_without_an_open_route_has_no_send_grant_or_physical_upload() {
    let _sessions = sessions();
    let (_temp, app, _) = unscheduled();
    let task = add(&app, 2).task;
    let store = &*app.shared.store;
    writer(&app, task, |worker, binding| {
        select(worker, binding);
        worker
            .checkpoints
            .configure_sharing(binding, during())
            .expect("configure");
        let before = app.task(task).expect("selected");
        let result = worker.act(DriveAction::Sharing, &before, Some(binding));
        let after = app.task(task).expect("waiting");
        assert_eq!(
            store
                .sharing_status(store.history(), &after)
                .expect("policy")
                .latest,
            None
        );
        assert_eq!(before.checkpoint_serial(), after.checkpoint_serial());
        assert_eq!(result, Ok(DriveOutcome::After(Duration::from_secs(1))));
        assert_eq!(worker.sharing, Some(SharingReply::Stopped));
        assert!(!worker.driver.swarm(binding).expect("swarm").upload_enabled);
    });
    app.shared.stop();
    app.shared.announcers.join().expect("join");
}

#[test]
fn resume_before_the_next_observation_retries_the_exact_failed_writer_once() {
    let _sessions = sessions();
    let (_temp, app, _) = unscheduled();
    let id = add(&app, 2).task;
    writer(&app, id, |worker, binding| {
        select(worker, binding);
        let task = app.task(id).expect("bound");
        worker.hold = Hold::Space(task.control_version(), Local::Clear);
        let parking = &app.shared.parking;
        parking.set(&task, worker.report(&task, false));
        let version = app
            .configure_task(id, crate::TaskEdit::Sharing(during()), None)
            .expect("enable");
        assert_eq!(app.resume(id, Some(version)), Ok(version));
        let edited = app.task(id).expect("new intent");
        assert!(parking.take_retry(&edited));
        assert!(!parking.take_retry(&edited));
    });
    app.shared.stop();
    app.shared.announcers.join().expect("join");
}

#[test]
fn an_edit_prevents_a_send_and_an_old_grant_cannot_enable_a_withdrawn_route() {
    let _sessions = sessions();
    let (_temp, app, _) = unscheduled();
    let task = add(&app, 2).task;
    let shared = &app.shared;
    let store = &*shared.store;
    writer(&app, task, |worker, binding| {
        select(worker, binding);
        worker
            .checkpoints
            .configure_sharing(binding, during())
            .expect("configure");
        open(&app, worker, binding);
        let current = app.task(task).expect("selected");
        let edit = shared.exclusive(task).expect("editing");
        let step = |worker: &mut SessionWorker<'_>, snapshot: &Task| {
            worker.turn(DriveAction::Sharing, snapshot, Some(binding), false)
        };
        assert_eq!(step(worker, &current), Ok(DriveOutcome::Retry));
        assert_eq!(app.task(task), Ok(current.clone()));
        assert!(
            !worker
                .driver
                .swarm(binding)
                .expect("disabled")
                .upload_enabled
        );
        drop(edit);
        eventually(|| {
            step(worker, &app.task(task).expect("current")).expect("sharing");
            worker.sharing == Some(SharingReply::Active)
        });
        let active = app.task(task).expect("granted");
        let grant = store
            .sharing_status(store.history(), &active)
            .expect("active")
            .latest
            .expect("send");
        assert!(grant.enabled() && worker.driver.swarm(binding).expect("on").upload_enabled);
        worker.network.invalidate();
        step(worker, &active).expect("withdrawn");
        assert_eq!(worker.sharing, Some(SharingReply::Stopped));
        assert_eq!(worker.driver.share(grant), Ok(SharingReply::Stopped));
        assert!(!worker.driver.swarm(binding).expect("off").upload_enabled);
    });
    shared.stop();
    shared.announcers.join().expect("join");
}

#[test]
fn a_fresh_grant_or_inspection_cannot_straddle_a_managed_edit() {
    let _sessions = sessions();
    let (_temp, app, _) = unscheduled();
    let id = add(&app, 2).task;
    writer(&app, id, |worker, binding| {
        select(worker, binding);
        worker
            .checkpoints
            .configure_sharing(binding, during())
            .expect("initial checkpoint");
        open(&app, worker, binding);
        let before = app.task(id).expect("selected");
        let edit = app.shared.exclusive(id).expect("editing");
        assert_eq!(
            worker.network_turn(&before, binding, DriveAction::Restrict),
            Err(ProfileError::Storage(StoreFailure::Busy))
        );
        drop(edit);
        assert_eq!(
            worker.network_turn(&before, binding, DriveAction::Restrict),
            Ok(DriveOutcome::Done)
        );
    });
    app.shared.stop();
    app.shared.announcers.join().expect("join");
}
