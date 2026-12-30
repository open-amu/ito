//! A fresh writer must be able to request a peer route for a retained seed
//! goal before it can prove that the new upload gate has opened.

use crate::{
    Activity, Binding, Completion, ManagedProfile, NetworkCapability, NetworkLimits,
    NetworkSettings, PrincipalId, ProfileClient, ProfileOptions, ShutdownState, TaskId,
    fixture::{add, eventually, profile},
    playback::tests::driver,
};
use ito_domain::{SharingGoal, SharingPolicy};
use ito_ports::{
    files::FileStore,
    network::{NetworkDriver, NetworkInspection, NetworkSessionStore},
    sharing::SharingStore,
};
use ito_runtime::Checkpoints;
use std::{fs, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(15);

fn reopen(temp: &tempfile::TempDir) -> (ManagedProfile, ProfileClient) {
    let options = ProfileOptions::new(temp.path().join("db/tasks.db"), temp.path().join("output"));
    let host = ManagedProfile::open(options).expect("reopen");
    let app = host
        .client(PrincipalId::new(1).expect("principal"))
        .expect("client");
    (host, app)
}

fn verified(app: &ProfileClient, task: TaskId) -> Binding {
    eventually(|| {
        let current = app.task(task).expect("replacement");
        current.completion() == Some(Completion::AllVerified)
            && current.checkpoint_serial().is_some()
            && !current.rechecking()
            && current
                .writers()
                .bindings()
                .any(|binding| current.writers().binding_paused(binding) == Some(false))
    });
    app.task(task)
        .expect("verified")
        .writers()
        .bindings()
        .next()
        .expect("live")
}

fn enable_seed(app: &ProfileClient, binding: Binding) {
    // The existing low-level setter uses this registration and scheduler.
    // Let the managed worker alone drive every physical upload action.
    let shared = &app.shared;
    let driver = driver(app, binding.attempt.execution.task);
    let store = &*shared.store;
    let checkpoints = Checkpoints::new(
        store,
        store.history(),
        &*driver,
        &shared.scheduler,
        &shared.clock,
    );
    let policy = SharingPolicy::Seed(SharingGoal::CONTINUOUS);
    shared
        .call(|| Ok(checkpoints.configure_sharing(binding, policy.clone())?))
        .expect("seal continuous seed goal");
    assert_eq!(
        shared.call(|| Ok(checkpoints.sharing_policy(binding)?)),
        Ok(policy)
    );
    assert!(!driver.swarm(binding).expect("no route").upload_enabled);
}

#[test]
fn a_retained_seed_goal_reopens_the_route_before_the_new_upload_grant() {
    let (_sessions, temp, host, app) = profile();
    let task = add(&app, 2).task;
    eventually(|| {
        app.task_view(task).map(|view| view.record.completion()) == Ok(Some(Completion::Incomplete))
    });
    let store = &*app.shared.store;
    let claim = store.manifest(store.history(), task).expect("claim");
    let payload = fs::read_dir(temp.path().join("output").join(claim.name()))
        .expect("task folder")
        .map(|entry| entry.expect("member").path())
        .find(|path| {
            path.file_name()
                .expect("name")
                .to_string_lossy()
                .starts_with("payload-")
        })
        .expect("selected file");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));

    // The fixture has a single nonempty v1 file and no tracker addresses.
    // Only the new picker's full recheck can prove this offline byte.
    fs::write(payload, b"a").expect("complete the stopped file");
    let (host, app) = reopen(&temp);
    let first = verified(&app, task);
    enable_seed(&app, first);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));

    let (host, app) = reopen(&temp);
    let binding = verified(&app, task);
    assert_ne!(binding.attempt.execution, first.attempt.execution);
    let store = &*app.shared.store;
    let status = || {
        store
            .network_status(store.history(), binding)
            .expect("route")
    };
    assert!(status().latest.is_none());
    assert!(
        !driver(&app, task)
            .swarm(binding)
            .expect("closed")
            .upload_enabled
    );
    let requested = NetworkSettings::new(
        [
            NetworkCapability::OutboundTcp,
            NetworkCapability::HttpTracker,
        ]
        .into(),
        NetworkLimits::new(8, 65_536, 8192).expect("limits"),
    )
    .expect("transport");
    let policy = host
        .configure_network(requested, Default::default())
        .expect("confirm");
    eventually(|| {
        let current = status();
        current.latest.as_ref().is_some_and(|record| {
            &record.action.policy == policy.policy()
                && current.covers(&record.action)
                && !record.action.needs_activation()
        })
    });
    let action = status().latest.expect("settled route").action;
    let NetworkInspection::Observed(actual) = driver(&app, task).inspect_network(&action) else {
        panic!("missing physical readback")
    };
    assert!(actual.matches(&action));
    assert_eq!(actual.actual, requested);
    assert_eq!(actual.connections, Default::default());
    eventually(|| app.task_view(task).map(|view| view.status.activity) == Ok(Activity::Sharing));
    let current = app.task(task).expect("sharing");
    let sharing = store
        .sharing_status(store.history(), &current)
        .expect("policy");
    assert_eq!(sharing.policy, SharingPolicy::Seed(SharingGoal::CONTINUOUS));
    let grant = sharing.latest.expect("new upload grant");
    assert_eq!(grant.binding(), binding);
    assert_eq!(Some(grant.selection()), current.confirmed_selection());
    assert!(grant.enabled());
    let swarm = driver(&app, task).swarm(binding).expect("upload gate");
    assert!(swarm.upload_enabled && swarm.eligible && !swarm.upload_fault);
    assert_eq!(swarm.accepted_bytes, 1);
    assert_eq!(swarm.uploaded_bytes, 0);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
