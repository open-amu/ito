//! Each host reopens the original profile and owns fresh pins. Only a
//! granted restart can replace the session and inherit the paused choice.

use super::super::{DriverError, Trial};
use super::{Launch, Role};
use ito_contracts::Host;
use ito_domain::{Desired, InstanceEpoch, ManifestId, SelectionStatus, Session, Task};
use ito_fs::{Root, WriteHandle};
use ito_libtorrent::{Libtorrent, LoopbackPeer};
use ito_ports::{checkpoint::CheckpointStore, files::FileStore, store::StoreFailure};
use ito_runtime::WorkerError;

fn successor(original: Session) -> Session {
    Session {
        instance: original.instance,
        epoch: InstanceEpoch::new(original.epoch.get() + 1).expect("new epoch"),
    }
}

fn peer(
    launch: &Launch<'_>,
    host: &Host,
    task: &Task,
    session: Session,
) -> Libtorrent<WriteHandle> {
    Libtorrent::from_magnet(
        session,
        host.history,
        task.download(),
        ManifestId::new(71).expect("same layout"),
        launch.magnet.to_owned(),
        LoopbackPeer::new(launch.port).expect("peer"),
        256,
    )
    .expect("magnet")
}

/// A second session may exist before its predecessor exits. Even a
/// confirmed pause and a valid checkpoint cannot replace exclusive custody.
pub(super) fn reject_live_handoff(trial: &Trial<()>, launch: &Launch<'_>) {
    let task = trial.task();
    let host = &trial.host;
    let store = host.store.as_ref();
    let history = host.history;
    let original = store.group(history, &task).expect("held files");
    let saved = store.checkpoint(history, &task).expect("committed capture");
    assert!(saved.is_some());
    let candidate = store.next_execution(history).expect("available identity");
    let session = successor(task.execution().session);
    let contender = peer(launch, host, &task, session);
    let worker = host.checkpoints(&contender);
    assert_eq!(
        worker.restart(launch.task, session, &trial.root),
        Err(WorkerError::Storage(StoreFailure::Busy))
    );
    assert_eq!(trial.task(), task);
    assert_eq!(store.next_execution(history), Ok(candidate));
    assert_eq!(store.checkpoint(history, &task), Ok(saved));
    assert!(store.group(history, &task).expect("unchanged files") == original);
    assert!(
        trial
            .driver
            .pump(trial.binding)
            .expect("original writer")
            .paused
    );
    contender.close().expect("retire unused contender");
}

pub(super) fn start(launch: &Launch<'_>, role: Role) -> Trial<()> {
    let host = Host::attach(launch.database);
    let root = Root::register(launch.directory, host.history.profile).expect("reopen root");
    let client = host.client(1);
    let old = host.snapshot(client.scope, launch.task);
    let group = host
        .store
        .manifest(host.history, launch.task)
        .expect("held");
    let directory = launch.directory.join(group.name());
    let original = old.execution().session;
    let session = match role {
        Role::Capture => original,
        Role::Restart => successor(original),
    };
    let driver = peer(launch, &host, &old, session);
    let attempt = match role {
        Role::Capture => host
            .delivery(&driver)
            .dispatch_files(launch.task, &root)
            .expect("first dispatch"),
        Role::Restart => {
            assert_eq!(old.desired(), Desired::Paused);
            let writer = old.writers().bindings().next().expect("old writer");
            assert_eq!(old.writers().binding_paused(writer), Some(true));
            let restart = host.checkpoints(&driver);
            restart
                .restart(launch.task, session, &root)
                .expect("restart")
        }
    };
    let task = host.snapshot(client.scope, launch.task);
    let binding = task.writers().bindings().next().expect("granted writer");
    assert_eq!(binding.attempt, attempt);
    assert_eq!(attempt.execution.session, session);
    assert_eq!(task.execution(), attempt.execution);
    assert_eq!(task.control_version(), old.control_version());
    if let Role::Restart = role {
        let previous = old.writers().bindings().next().expect("old writer");
        assert_ne!(previous.id, binding.id);
        assert_ne!(old.execution().id, task.execution().id);
        assert_eq!(
            task.execution().generation.get(),
            old.execution().generation.get() + 1
        );
        assert!(task.revision().get() > old.revision().get());
        assert_eq!(task.desired(), Desired::Paused);
        assert_eq!(
            task.selection(),
            old.confirmed_selection().map(SelectionStatus::Pending)
        );
        assert!(
            host.store
                .manifest(host.history, launch.task)
                .expect("same group")
                == group
        );
        assert_eq!(driver.pump(previous), Err(DriverError::Unauthorized));
    }
    Trial {
        driver,
        binding,
        client,
        host,
        root,
        directory,
        storage: (),
    }
}
