//! A real magnet with no metadata has neither a selection nor a checkpoint.
//! The verified binding must nevertheless be removable after the host dies.

use super::{
    Database, Format, Ipv4Addr, Launch, Role, Root, Source, StoreFailure, TcpListener, WriteHandle,
    exit::{self, Exit},
    layout, process, session, targets,
};
use crate::slots::Slot;
use ito_domain::{InstanceEpoch, ManifestId, Session};
use ito_libtorrent::DriverError;
use ito_ports::{acceptance::EngineService, files::FileStore, session::DriverSession};

pub(super) fn hold(launch: &Launch<'_>) {
    let (trial, previous) = session::start(launch, Role::Metadata);
    assert!(previous.is_none());
    assert_eq!(trial.driver.pump(trial.binding), Err(DriverError::Pending));
    assert_eq!(trial.task().selection(), None);
    assert_eq!(trial.task().checkpoint_serial(), None);
    layout::check_empty(&trial.directory, 0);
    process::barrier(&exit::identity(trial.host.history, trial.driver.session()));
    panic!("expected host death");
}

#[test]
fn a_magnet_killed_before_metadata_can_release_without_any_checkpoint() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("silent loopback");
    let source = Source::Direct(listener.local_addr().expect("bound").port());
    let magnet = format!("magnet:?xt=urn:btih:{}", "ab".repeat(20));
    let db = Database::temporary();
    let host = db.create();
    let history = host.history;
    let original = host.session;
    let workspace = ito_contracts::ManagedDir::new().expect("private root");
    let path = workspace.path().canonicalize().expect("directory");
    let root = Root::register(&path, history.profile).expect("register");
    let client = host.client(1);
    let task_id = host
        .files(&root)
        .create(client.create(1, 2, 3), &targets())
        .expect("base claim")
        .task;
    let group = host.store.manifest(history, task_id).expect("group");
    root.close();
    host.close();
    let child = Launch {
        database: &db.path(),
        directory: &path,
        task: task_id,
        source,
        magnet: &magnet,
        drained: false,
        format: Format::V1,
    }
    .spawn(Role::Metadata);
    child.expect(&exit::identity(history, original));
    assert!(matches!(
        WriteHandle::attach(&path, history.profile, &group),
        Err(StoreFailure::Busy)
    ));
    child.kill(&path, history.profile, &group);
    let proof = Exit::reaped(history, original);
    let host = db.reopen_after_kill();
    let root = ito_contracts::crash::register_after_kill(&path, history.profile);
    let client = host.client(1);
    let before = host.snapshot(client.scope, task_id);
    let binding = before.writers().bindings().next().expect("lost writer");
    assert_eq!(before.selection(), None);
    assert_eq!(before.checkpoint_serial(), None);
    let totals = db.totals();
    let fresh = Session {
        epoch: InstanceEpoch::new(original.epoch.get() + 1).expect("next session"),
        ..original
    };
    let _slot = Slot::acquire();
    let driver = source.driver(
        fresh,
        history,
        before.download(),
        ManifestId::new(71).expect("layout"),
        magnet,
    );
    assert!(
        host.checkpoints(&driver)
            .restart(task_id, fresh, &root)
            .is_err()
    );
    assert_eq!(
        host.checkpoints(&driver)
            .restart_after_exit(task_id, fresh, &root, &proof),
        Err(ito_runtime::WorkerError::CheckpointMissing(task_id))
    );
    assert_eq!(host.snapshot(client.scope, task_id), before);
    assert_eq!(db.totals(), totals);
    host.service
        .submit(client.remove(2, task_id, before.control_version()))
        .expect("remove");
    proof.release(&db, host, client, root, driver, binding);
    layout::check_empty(&path.join(group.name()), 0);
}
