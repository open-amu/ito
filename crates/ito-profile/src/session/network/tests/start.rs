//! Step a real writer without the coordinator. A control can finish
//! between two route observations without opening the transport.

use super::*;
use crate::{
    Activity, Discovery, NetworkCapability, NetworkLimits, ProfileClient, TaskBlocker,
    fixture::{TORRENT, add, eventually, sessions, unscheduled},
};
use ito_ports::control::Progress;
use ito_ports::shutdown::ShutdownStore;
use ito_runtime::Controls;

mod observation;
mod uploads;

type Sample = (Activity, Discovery);

struct Samples {
    selecting: Sample,
    selected: Sample,
    resuming: Sample,
    resumed: Sample,
    inherited: Sample,
    checking: Sample,
}

#[test]
fn a_new_download_waits_for_selection_without_a_network_warning() {
    assert_eq!(
        sample(false).selecting,
        (Activity::Starting, Discovery::Off)
    );
}

#[test]
fn a_resume_waits_for_the_writer_without_a_network_warning() {
    assert_eq!(sample(false).resuming, (Activity::Starting, Discovery::Off));
}

#[test]
fn a_confirmed_selection_waits_for_the_next_open_route() {
    assert_eq!(sample(false).selected, (Activity::Starting, Discovery::Off));
}

#[test]
fn a_resumed_writer_waits_for_the_next_open_route() {
    assert_eq!(sample(false).resumed, (Activity::Starting, Discovery::Off));
}

#[test]
fn a_recheck_keeps_discovery_off_on_an_open_host_policy() {
    let (activity, discovery) = sample(false).checking;
    assert!(matches!(activity, Activity::Checking(_)));
    assert_eq!(discovery, Discovery::Off);
}

#[test]
fn switching_networks_restricts_new_resumed_and_rechecking_writers() {
    let samples = sample(true);
    for status in [
        samples.selecting,
        samples.selected,
        samples.resuming,
        samples.resumed,
        samples.inherited,
    ] {
        assert_eq!(
            status,
            (
                Activity::Blocked(TaskBlocker::NetworkConditions),
                Discovery::Off
            )
        );
    }
}

fn sample(switching: bool) -> Samples {
    let _sessions = sessions();
    let (_temp, app, _) = unscheduled();
    let shared = &app.shared;
    let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
    let settings = NetworkSettings::new(
        [NetworkCapability::OutboundTcp].into(),
        NetworkLimits::new(Some(16), Some(65_536), Some(8_192)).expect("budget"),
    )
    .expect("transport");
    let conditions = crate::NetworkConditions {
        switching,
        ..Default::default()
    };
    let policy = network
        .configure_shared(
            &network.policy().expect("initial"),
            settings,
            conditions,
            crate::SESSIONS,
        )
        .expect("confirm");
    *shared.network.lock().expect("policy") = Some(policy);
    let row = add(&app, 2);
    let task = row.task;
    let (selecting, selected, resuming, resumed) = writer(&app, task, |worker, binding| {
        let selecting = restrict(&app, worker, binding);
        assert_eq!(
            app.task_view(task)
                .expect("selection pending")
                .status
                .network,
            None
        );
        select(worker, binding);
        let selected = status(&app, worker, binding);

        let pause = app.pause(task, Some(row.control_version)).expect("pause");
        let controls = Controls::new(
            &*shared.store,
            shared.store.history(),
            &**worker.driver,
            &shared.scheduler,
        );
        eventually(|| controls.drive(binding).expect("pause") == Progress::Applied);
        worker.checkpoints.capture(binding).expect("seal pause");
        let saved = app
            .task_view(task)
            .expect("pause seal")
            .record
            .progress
            .expect("coverage");
        assert_eq!((saved.verified_bytes(), saved.wanted_bytes()), (0, 1));
        app.resume(task, Some(pause)).expect("resume");
        assert!(app.task(task).expect("paused").writers().all_paused());
        let resuming = restrict(&app, worker, binding);
        eventually(|| controls.drive(binding).expect("resume") == Progress::Applied);
        assert!(!app.task(task).expect("running").writers().all_paused());
        let resumed = status(&app, worker, binding);
        assert_eq!(
            app.task_view(task).expect("resumed").status.verified,
            Some(saved.into())
        );
        (selecting, selected, resuming, resumed)
    });
    let (inherited, checking) = writer(&app, task, |worker, binding| {
        assert!(app.task(task).expect("replacement").rechecking());
        let controls = Controls::new(
            &*shared.store,
            shared.store.history(),
            &**worker.driver,
            &shared.scheduler,
        );
        eventually(|| controls.drive(binding).expect("pause for recheck") == Progress::Applied);
        let inherited = restrict(&app, worker, binding);
        select(worker, binding);
        assert_eq!(worker.checkpoints.recheck(binding, None), Ok(false));
        let checking = status(&app, worker, binding);
        let view = app.task_view(task).expect("checking");
        assert_eq!(
            view.status.verified,
            Some(crate::VerifiedBytes {
                bytes: 0,
                wanted: 1
            })
        );
        assert_eq!(view.status.traffic, None);
        assert_eq!(view.status.network, None);
        eventually(|| {
            worker
                .checkpoints
                .recheck(binding, None)
                .expect("finish recheck")
        });
        (inherited, checking)
    });
    shared.stop();
    shared.announcers.join().expect("announcers");
    assert_eq!(
        shared
            .store
            .finish_shutdown(shared.store.history(), Duration::from_secs(10)),
        Ok(true)
    );
    shared.lock.close().expect("release profile");
    Samples {
        selecting,
        selected,
        resuming,
        resumed,
        inherited,
        checking,
    }
}

fn writer<T>(
    app: &ProfileClient,
    task_id: TaskId,
    run: impl FnOnce(&mut SessionWorker<'_>, Binding) -> T,
) -> T {
    let shared = &app.shared;
    let task = app.task(task_id).expect("queued");
    let store = &*shared.store;
    let history = store.history();
    let root = shared.output(task_id).expect("root").root;
    let session = task.execution().session;
    shared.lock.register(session).expect("register");
    let driver = Arc::new(
        Driver::with_trackers(
            session,
            history,
            task.download(),
            task.latest_selection().expect("choice").manifest_id,
            TORRENT.to_vec(),
            64,
        )
        .expect("writer"),
    );
    let mut worker = SessionWorker {
        shared,
        driver: &driver,
        root: &root,
        task_id,
        privacy: SourcePrivacy::Public,
        signal: &Signal::new(),
        checkpoints: Checkpoints::new(store, history, &*driver, &shared.scheduler, &shared.clock),
        received: 0,
        checked: false,
        inspection: None,
        waiter: None,
        transfer: Transfer::Idle,
        hold: Hold::default(),
        sharing: None,
        flow: None,
        network: Route::default(),
    };
    worker
        .act(DriveAction::Dispatch, &task, None)
        .expect("dispatch");
    let current = app.task(task_id).expect("bound");
    let binding = current.writers().bindings().next().expect("binding");
    let result = run(&mut worker, binding);
    worker
        .retire(&app.task(task_id).expect("current"))
        .expect("retire");
    Arc::into_inner(driver)
        .expect("sole owner")
        .close()
        .expect("join");
    shared.lock.retire(session).expect("release");
    result
}

fn select(worker: &SessionWorker<'_>, binding: Binding) {
    let shared = worker.shared;
    eventually(|| worker.driver.pump(binding).expect("checked").checked);
    let controls = Controls::new(
        &*shared.store,
        shared.store.history(),
        &**worker.driver,
        &shared.scheduler,
    );
    eventually(|| {
        controls
            .drive_selection(binding, worker.root)
            .expect("selection")
            == Progress::Applied
    });
    assert!(
        shared
            .task(worker.task_id)
            .expect("selected")
            .confirmed_selection()
            .is_some()
    );
}

fn restrict(app: &ProfileClient, worker: &mut SessionWorker<'_>, binding: Binding) -> Sample {
    let task = app.task(worker.task_id).expect("current");
    assert_eq!(worker.network.changed(worker.shared, &task), Ok(true));
    eventually(|| {
        worker
            .network_turn(&task, binding, DriveAction::Restrict)
            .expect("review")
            == DriveOutcome::Done
    });
    assert_eq!(app.task(worker.task_id), Ok(task));
    status(app, worker, binding)
}

fn status(app: &ProfileClient, worker: &SessionWorker<'_>, binding: Binding) -> Sample {
    let shared = worker.shared;
    let (task, _, pending) = worker.snapshot(Some(binding)).expect("snapshot");
    assert!(!pending);
    assert_eq!(worker.network.changed(shared, &task), Ok(false));
    shared.parking.set(&task, worker.report(&task, pending));
    let status = app.task_view(worker.task_id).expect("status").status;
    (status.activity, status.discovery)
}

#[test]
fn a_damaged_writer_withdraws_its_published_sample_before_draining() {
    let _sessions = sessions();
    let (_temp, app, _) = unscheduled();
    let id = add(&app, 2).task;
    let (before, after) = writer(&app, id, |worker, binding| {
        select(worker, binding);
        let task = app.task(id).expect("selected");
        let observation = Observation::transferring(&task, binding, Instant::now());
        app.shared.parking.set(
            &task,
            Report::Live(Hold::default(), RouteFact::Active(None), observation),
        );
        let before = app.task_view(id).expect("live").status;
        worker.damaged(&task, binding);
        let after = app.task_view(id).expect("draining").status;
        (before, after)
    });
    app.shared.stop();
    app.shared.announcers.join().expect("join");
    assert!(before.traffic.is_some() && before.verified.is_some());
    assert_eq!(after.traffic, None);
    assert_eq!(after.verified, None);
    assert_eq!(after.discovery, Discovery::Off);
}
