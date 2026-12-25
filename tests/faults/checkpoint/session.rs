//! Each host reopens the original profile and owns fresh pins. Only a
//! granted restart can replace the session and inherit the paused choice.

use super::super::{DriverError, Trial};
use super::{Launch, Role, inherited};
use ito_contracts::Host;
use ito_domain::{ControlEffect, InstanceEpoch, ManifestId, SelectionStatus, Session, Task};
use ito_fs::{Root, WriteHandle};
use ito_libtorrent::Libtorrent;
use ito_ports::{
    checkpoint::CheckpointStore, control::Action, delivery::CreateEvidence, files::FileStore,
    store::StoreFailure,
};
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
    use ito_libtorrent::sources::Magnet;
    use ito_ports::sources::SourceKind;

    // Each process must isolate the same source fields before registration.
    // The controlled peer remains the only permitted discovery mechanism.
    let tracker = "https://tracker.invalid/token";
    let seed = "https://seed.invalid/media";
    let explicit = "192.0.2.2:1";
    let raw = format!("{}&tr={tracker}&ws={seed}&x.pe={explicit}", launch.magnet);
    let (clean, list) = Magnet::extract(&raw).expect("separate magnet sources");
    assert_eq!(list.discarded(), 0);
    assert_eq!(
        list.entries()
            .iter()
            .map(|item| (item.kind(), item.value()))
            .collect::<Vec<_>>(),
        [
            (SourceKind::Tracker, tracker),
            (SourceKind::WebSeed, seed),
            (SourceKind::ExplicitPeer, explicit),
        ]
    );
    let topics = clean.into_topics();
    assert_eq!(topics, launch.magnet);
    launch.source.driver(
        session,
        host.history,
        task.download(),
        ManifestId::new(71).expect("same layout"),
        topics,
    )
}

/// A contender cannot replace the active owner, including one between
/// rehashing its last piece and publishing a checkpoint.
pub(super) fn reject_live_handoff(trial: &Trial<()>, launch: &Launch<'_>) {
    let task = trial.task();
    let host = &trial.host;
    let store = host.store.as_ref();
    let history = host.history;
    let original = store.group(history, &task).expect("held files");
    let saved = store.checkpoint(history, &task).expect("committed capture");
    let inherited = task
        .rechecking()
        .then(|| store.candidates(history, &task).expect("origin"));
    assert_ne!(saved.is_some(), inherited.is_some());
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
    if let Some(source) = inherited {
        assert_eq!(store.candidates(history, &task), Ok(source));
    }
    assert!(store.group(history, &task).expect("unchanged files") == original);
    let observed = trial.driver.pump(trial.binding).expect("original writer");
    assert_eq!(
        task.writers().binding_paused(trial.binding),
        Some(observed.paused)
    );
    contender.close().expect("retire unused contender");
}

pub(super) fn start(launch: &Launch<'_>, role: Role) -> (Trial<()>, Option<Action>) {
    let (host, root) = match role {
        Role::Interrupt(_) | Role::Restart | Role::Reseed => {
            let host = Host::attach_after_kill(launch.database);
            let root =
                ito_contracts::crash::register_after_kill(launch.directory, host.history.profile);
            (host, root)
        }
        Role::Capture(_) | Role::Seed | Role::Closing | Role::Metadata => {
            let host = Host::attach(launch.database);
            let root = Root::register(launch.directory, host.history.profile).expect("reopen root");
            (host, root)
        }
    };
    let client = role.client(&host);
    let old = host.snapshot(client.scope, launch.task);
    let previous_action = inherited::pending(&host, &old);
    let previous_grant = match role {
        Role::Reseed => Some(super::seeding::grant(&host, &old)),
        Role::Closing
        | Role::Metadata
        | Role::Seed
        | Role::Capture(_)
        | Role::Interrupt(_)
        | Role::Restart => super::sharing::prior(&host, &old),
    };
    let group = host
        .store
        .manifest(host.history, launch.task)
        .expect("held");
    let directory = launch.directory.join(group.name());
    let original = old.execution().session;
    let session = match role {
        Role::Capture(_) | Role::Seed | Role::Closing | Role::Metadata => original,
        Role::Interrupt(_) | Role::Restart | Role::Reseed => successor(original),
    };
    let driver = peer(launch, &host, &old, session);
    let attempt = match role {
        Role::Capture(_) | Role::Seed | Role::Closing | Role::Metadata => host
            .delivery(&driver)
            .dispatch_files(launch.task, &root)
            .expect("first dispatch"),
        Role::Interrupt(_) | Role::Restart | Role::Reseed => {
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
    if let Role::Restart | Role::Interrupt(_) | Role::Reseed = role {
        let previous = old.writers().bindings().next().expect("old writer");
        assert_ne!(previous.id, binding.id);
        assert_ne!(old.execution().id, task.execution().id);
        assert_eq!(
            task.execution().generation.get(),
            old.execution().generation.get() + 1
        );
        assert!(task.revision().get() > old.revision().get());
        assert_eq!(task.desired(), old.desired());
        assert!(task.rechecking());
        assert_eq!(task.binding_action(binding), Some(ControlEffect::Pause));
        assert_eq!(
            task.selection(),
            old.selection()
                .map(|choice| SelectionStatus::Pending(choice.key()))
        );
        assert!(
            host.store
                .manifest(host.history, launch.task)
                .expect("same group")
                == group
        );
        assert_eq!(driver.pump(previous), Err(DriverError::Unauthorized));
        assert!(matches!(
            driver.transfer_waiter(previous),
            Err(DriverError::Unauthorized)
        ));
        assert_eq!(
            host.delivery(&driver)
                .observe(CreateEvidence::Bound(previous)),
            Err(WorkerError::UnmatchedEvidence)
        );
        assert_eq!(host.snapshot(client.scope, launch.task), task);
    }
    let trial = Trial {
        driver,
        binding,
        client,
        host,
        root,
        directory,
        storage: (),
    };
    if let Some(grant) = previous_grant {
        super::sharing::reject_prior(&trial, grant);
    }
    (trial, previous_action)
}
