//! Rechecking all saved bytes can rebuild a complete picker. The persisted
//! seed policy cannot carry the previous writer's physical upload grant.

use super::{
    super::{
        Trial,
        layout::{self, Format, PIECE},
        swarm::{Peers, reject_interior, share_all, share_interior},
        targets,
        transfer::{middle, wait_for_pieces},
    },
    Launch, Role, poll,
    process::barrier,
    session::start,
};
use ito_contracts::{Database, Host};
use ito_domain::{Completion, FileId, Selection, SharingGoal, SharingPolicy, Task};
use ito_fs::{Root, WriteHandle};
use ito_ports::{
    acceptance::EngineService,
    checkpoint::CheckpointStore,
    control::Progress,
    files::FileStore,
    sharing::{SharingAction, SharingDriver, SharingReply, SharingStore},
    store::StoreFailure,
};
use ito_runtime::Periodic;

const POLICY: SharingPolicy = SharingPolicy::Seed(SharingGoal::CONTINUOUS);

#[test]
fn a_killed_seeder_must_recheck_every_piece_and_grant_uploads_again_before_serving_a_full_copy() {
    let (mut peers, magnet) = Peers::full();
    let database = Database::temporary();
    let host = database.create();
    let profile = host.history.profile;
    let workspace = ito_contracts::ManagedDir::new().expect("private root");
    let path = workspace.path().canonicalize().expect("root");
    let root = Root::register(&path, profile).expect("register");
    let task = host
        .files(&root)
        .create(host.client(1).create(1, 2, 3), &targets())
        .expect("claim")
        .task;
    let manifest = host.store.manifest(host.history, task).expect("group");
    root.close();
    host.close();
    let launch = Launch {
        database: &database.path(),
        directory: &path,
        task,
        source: peers.source(),
        drained: false,
        magnet: &magnet,
        format: Format::V1,
    };
    let first = launch.spawn(Role::Seed);
    first.expect("seeding");
    assert!(matches!(
        WriteHandle::attach(&path, profile, &manifest),
        Err(StoreFailure::Busy)
    ));
    first.kill(&path, profile, &manifest);
    let total = layout::check_complete_files(&path.join(manifest.name()));
    assert_eq!(peers.uploaded(), total);
    assert_eq!(database.totals().claims, 1);
    let next = launch.spawn(Role::Reseed);
    next.expect("blocked");
    let held = database.totals();
    assert_eq!((held.tasks, held.executions, held.claims), (1, 2, 1));
    next.finish();
    assert_eq!(peers.uploaded(), total);
    peers.close();
    assert_eq!(database.totals().claims, 0);
    layout::check_complete_files(&path.join(manifest.name()));
}

pub(super) fn grant(host: &Host, task: &Task) -> SharingAction {
    let status = host
        .store
        .sharing_status(host.history, task)
        .expect("seed action");
    assert_eq!(status.policy, POLICY);
    let action = status.latest.expect("authorized");
    assert!(action.enabled() && task.writers().contains(action.binding()));
    action
}

fn all(trial: &Trial<()>) -> Selection {
    let base = middle(trial, Format::V1);
    let files = [1, 2, 3].map(|slot| FileId::new(slot).expect("v1 file"));
    Selection::new(base.manifest(), base.manifest_id(), &files).expect("all files")
}

pub(super) fn capture(launch: &Launch<'_>) {
    let (trial, pending) = start(launch, Role::Seed);
    assert_eq!(pending, None);
    let choice = all(&trial);
    launch.source.check_encryption(&trial);
    let task = trial.select(choice);
    let binding = trial.binding;
    trial.driver.start_transfer(&task).expect("download");
    let observed = wait_for_pieces(&trial, 0..34);
    let total = layout::check_complete_files(&trial.directory);
    assert_eq!(observed.network_bytes, total);
    let worker = trial.host.checkpoints(&trial.driver);
    assert_eq!(worker.completion(binding), Ok(Completion::AllVerified));
    worker
        .configure_sharing(binding, POLICY)
        .expect("seed policy");
    assert_eq!(worker.drive_sharing(binding), Ok(SharingReply::Active));
    share_interior(&trial);
    let Periodic::Captured(saved) = worker.periodic(binding).expect("running sample") else {
        panic!("first periodic sample deferred")
    };
    assert!(saved.verified().iter().all(|piece| *piece));
    assert_eq!(saved.stats().uploaded_bytes(), PIECE as u64);
    assert_eq!(saved.stats().downloaded_bytes(), total);
    let original = grant(&trial.host, &trial.task());
    assert_eq!(
        trial.driver.inspect_sharing(original),
        Ok(SharingReply::Active)
    );
    barrier("seeding");
    panic!("the supervisor must terminate the active seeder");
}

pub(super) fn restart(launch: &Launch<'_>) {
    let (trial, pending) = start(launch, Role::Reseed);
    assert_eq!(pending, None);
    let total = layout::check_complete_files(&trial.directory);
    let choice = all(&trial);
    launch.source.check_encryption(&trial);
    let binding = trial.binding;
    assert_eq!(trial.drive(), Progress::Applied);
    let controls = trial.host.controls(&trial.driver);
    assert_eq!(
        controls.drive_selection(binding, &trial.root),
        Ok(Progress::Uncertain)
    );
    assert_eq!(trial.drive(), Progress::Applied);
    assert_eq!(trial.task().confirmed_selection(), Some(choice.key()));
    let mut worker = trial.host.checkpoints(&trial.driver);
    poll("full recheck", || {
        worker
            .recheck(binding, None)
            .expect("recheck")
            .then_some(())
    });
    assert_eq!(
        worker.recheck_progress().expect("rechecked").checked_bytes,
        total
    );
    assert_eq!(worker.completion(binding), Ok(Completion::AllVerified));
    let host = &trial.host;
    let sealed = host
        .store
        .checkpoint(host.history, &trial.task())
        .expect("readback")
        .expect("sealed");
    assert_eq!(sealed.stats().uploaded_bytes(), PIECE as u64);
    assert_eq!(sealed.stats().last_sample().uploaded_bytes, 0);
    assert!(!sealed.stats().is_complete());
    let inherited = host
        .store
        .sharing_status(host.history, &trial.task())
        .expect("rebound");
    assert_eq!(inherited.policy, POLICY);
    assert_eq!(inherited.latest, None);
    assert_eq!(trial.drive(), Progress::Applied);
    let running = trial.task();
    trial.driver.start_transfer(&running).expect("resume");
    // Even with an entirely verified picker, policy alone cannot serve a block.
    reject_interior(&trial);
    let blocked = trial.driver.swarm(binding).expect("initial gate");
    assert!(!blocked.upload_enabled && !blocked.upload_fault);
    assert_eq!(blocked.uploaded_bytes, 0);
    assert_eq!(trial.task(), running);
    barrier("blocked");
    assert_eq!(worker.drive_sharing(binding), Ok(SharingReply::Active));
    assert_eq!(grant(host, &trial.task()).binding(), binding);
    share_all(&trial, total);
    let observed = trial.driver.pump(binding).expect("no redownload");
    assert_eq!(observed.network_bytes, 0);
    let task = launch.task;
    let pause = trial.client.pause(3, task, running.control_version());
    let paused = trial.motion(pause, true);
    let finished = worker.capture(binding).expect("meter");
    assert_eq!(finished.stats().uploaded_bytes(), PIECE as u64 + total);
    assert_eq!(finished.stats().downloaded_bytes(), total);
    drop(worker);
    let files = host.files(&trial.root);
    let remove = trial.client.remove(4, task, paused.control_version());
    host.service.submit(remove).expect("remove");
    assert_eq!(files.release(task), Ok(false));
    assert_eq!(trial.drive(), Progress::Drained);
    assert_eq!(files.release(task), Ok(true));
    trial.driver.close().expect("join");
    trial.root.close();
    trial.host.close();
}
