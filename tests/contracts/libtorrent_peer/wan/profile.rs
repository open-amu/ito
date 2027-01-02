//! Reopen the physical roots and database before claiming a fresh instance.
//! Only the trait implementation holding synthetic keys is simulated.

use super::{peer, tracker::Station, *};
use ito_credentials::{KeySlot, KeyStore, KeyVersion, SecretKey, Vault};
use ito_domain::{FileId, InstanceEpoch, Session};
use ito_ports::{
    network::NetworkPhase,
    sources::{SourceError, SourceKind, SourceList},
    store::ProfileId,
};

struct Keys;
impl KeyStore for Keys {
    fn load(&self, _: ProfileId, slot: KeySlot) -> Result<SecretKey, SourceError> {
        Ok(SecretKey::new(match slot {
            KeySlot::Replay => [1; 32],
            KeySlot::Encryption(_) => [2; 32],
        }))
    }
    fn insert(&self, _: ProfileId, _: KeySlot, _: &SecretKey) -> Result<(), SourceError> {
        panic!("no provisioning")
    }
}

pub(super) fn vault(host: &Host) -> Vault<'static> {
    Vault::new(
        &Keys,
        host.history.profile,
        KeyVersion::new(1).expect("key"),
    )
}

type Driver = Libtorrent<WriteHandle>;
type Registration = fn(&Host, Session, &Task) -> Driver;

pub(super) fn driver(host: &Host, session: Session, task: &Task) -> Driver {
    Libtorrent::with_trackers(
        session,
        host.history,
        task.download(),
        ManifestId::new(71).expect("manifest"),
        peer::metainfo(),
        64,
    )
    .expect("public registration")
}

pub(super) fn site(host: &Host, session: Session, task: &Task) -> Driver {
    let driver = Libtorrent::with_private_trackers(
        session,
        host.history,
        task.download(),
        ManifestId::new(71).expect("manifest"),
        peer::private(),
        64,
    )
    .expect("private registration");
    assert!(driver.accepts_network_source(SourcePrivacy::Private));
    assert!(!driver.accepts_network_source(SourcePrivacy::Public));
    driver
}

pub(super) fn create(stations: &[&Station]) -> (Profile, ito_domain::TaskId) {
    create_with_metainfo(stations, peer::metainfo())
}

pub(super) fn create_with_metainfo(
    stations: &[&Station],
    metadata: Vec<u8>,
) -> (Profile, ito_domain::TaskId) {
    let (info, _) = ito_libtorrent::sources::Metainfo::extract(&metadata).expect("fixture");
    let slot = slots::Slot::acquire();
    let database = Database::temporary();
    let host = database.create();
    let client = host.client(1);
    let workspace = tempfile::tempdir().expect("root");
    let root = Root::register(workspace.path(), host.history.profile).expect("managed");
    let mut sources = SourceList::new();
    for station in stations {
        sources
            .push(SourceKind::Tracker, 0, &station.url)
            .expect("station");
    }
    let files = host.files(&root);
    let request = client.create(1, 2, 3);
    let receipt = if stations.is_empty() {
        files
            .create_with_metainfo(request, &targets(), info.metainfo_bytes())
            .expect("no tracker")
    } else {
        files
            .sources(&vault(&host))
            .create_with_metainfo(request, &targets(), &sources, info.metainfo_bytes())
            .expect("durable credentials")
    };
    host.close();
    (
        Profile {
            database,
            _workspace: workspace,
            _slot: slot,
        },
        receipt.task,
    )
}

pub(super) fn attach(
    database: &std::path::Path,
    path: &std::path::Path,
    id: ito_domain::TaskId,
) -> Trial<()> {
    attach_with(database, path, id, |driver| driver)
}

pub(super) fn attach_with(
    database: &std::path::Path,
    path: &std::path::Path,
    id: ito_domain::TaskId,
    configure: impl FnOnce(Libtorrent<WriteHandle>) -> Libtorrent<WriteHandle>,
) -> Trial<()> {
    attach_registered(database, path, id, driver, configure)
}

pub(super) fn attach_registered(
    database: &std::path::Path,
    path: &std::path::Path,
    task_id: ito_domain::TaskId,
    register: impl FnOnce(&Host, Session, &Task) -> Driver,
    configure: impl FnOnce(Driver) -> Driver,
) -> Trial<()> {
    let host = Host::attach(database);
    let root = Root::register(path, host.history.profile).expect("reopen root");
    let client = host.client(1);
    let task = host.snapshot(client.scope, task_id);
    let directory = path.join(
        host.store
            .manifest(host.history, task_id)
            .expect("manifest")
            .name(),
    );
    let driver = configure(register(&host, host.session, &task));
    host.delivery(&driver)
        .dispatch_files(task_id, &root)
        .expect("dispatch");
    let task = host.snapshot(client.scope, task_id);
    let binding = task.writers().bindings().next().expect("bound");
    let trial = Trial {
        driver,
        binding,
        client,
        host,
        root,
        directory,
        storage: (),
    };
    let manifest = poll("metadata", || {
        let observation = trial.driver.pump(binding).expect("pump");
        assert_eq!(observation.network_bytes, 0);
        (observation.checked && observation.idle).then_some(observation.manifest)
    });
    let choice = Selection::new(
        &manifest,
        manifest.manifest_id(),
        &[FileId::new(1).expect("file")],
    )
    .expect("all");
    trial.select(choice);
    trial
}

// The active tracker binding must own the whole budget exactly once. Look
// at all allocations, including any left behind by an earlier policy.
pub(super) fn allocation(storage: &Profile, owner: Option<Binding>) {
    let rows: Vec<(u64, bool)> = storage
        .database
        .reader()
        .prepare(
            "SELECT a.binding_id, a.network_version=p.network_version
                    AND a.session_connections=p.connection_limit
                    AND a.session_download=p.download_limit
                    AND a.session_upload=p.upload_limit
               FROM tracker_allocations a CROSS JOIN network_policy p",
        )
        .expect("allocation ledger")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("owners");
    let expected = owner.map(|binding| (binding.id.get(), true));
    assert_eq!(rows, expected.as_slice());
}

pub(super) fn restart(storage: Profile, id: ito_domain::TaskId) -> Trial {
    let trial = replace(&storage, id, driver, |d| d, 4 * 16384);
    owned(storage, trial)
}

pub(super) fn owned(storage: Profile, trial: Trial<()>) -> Trial {
    Trial {
        storage,
        driver: trial.driver,
        binding: trial.binding,
        client: trial.client,
        host: trial.host,
        root: trial.root,
        directory: trial.directory,
    }
}

pub(super) fn restart_route(
    storage: &Profile,
    task_id: ito_domain::TaskId,
    configure: impl FnOnce(Driver) -> Driver,
) -> Trial<()> {
    replace(storage, task_id, driver, configure, 0)
}

pub(super) fn replace(
    storage: &Profile,
    task_id: ito_domain::TaskId,
    register: Registration,
    configure: impl FnOnce(Driver) -> Driver,
    expected_verified: u64,
) -> Trial<()> {
    let host = storage.database.reopen();
    assert!(!host.store.previously_clean());
    let client = host.client(1);
    let prior_task = host.snapshot(client.scope, task_id);
    let original = prior_task.execution();
    let previous = prior_task.writers().bindings().next().expect("old writer");
    let old = host
        .store
        .network_status(host.history, previous)
        .expect("lost driver");
    assert_eq!(old.published_settings(), NetworkSettings::CLOSED);
    let prior = old.latest.expect("prior allocation");
    assert_eq!(prior.phase, NetworkPhase::Unverified);
    // A withdrawn route stays closed. Losing a live driver cannot free its
    // allocation before another execution has taken custody of every pin.
    let reserved = prior.action.settings() != NetworkSettings::CLOSED;
    if expected_verified != 0 {
        assert!(reserved);
    }
    allocation(storage, reserved.then_some(previous));
    let directory = storage._workspace.path().join(
        host.store
            .manifest(host.history, task_id)
            .expect("layout")
            .name(),
    );
    let root = Root::register(storage._workspace.path(), host.history.profile).expect("reopen");
    let session = Session {
        instance: original.session.instance,
        epoch: InstanceEpoch::new(original.session.epoch.get() + 1).expect("epoch"),
    };
    let driver = configure(register(&host, session, &prior_task));
    host.checkpoints(&driver)
        .restart(original.task, session, &root)
        .expect("new session");
    let rebound = host.snapshot(client.scope, original.task);
    let binding = rebound.writers().bindings().next().expect("new writer");
    assert_ne!(binding, previous);
    assert_ne!(binding.id, previous.id);
    allocation(storage, None);
    assert_eq!(driver.pump(previous), Err(DriverError::Unauthorized));
    assert!(matches!(
        driver.tracker_identity(
            &prior.action,
            prior_task.confirmed_selection().expect("old selection")
        ),
        Err(TrackerError::Forbidden | TrackerError::Cancelled)
    ));
    assert_eq!(
        driver.inspect_network(&prior.action),
        NetworkInspection::Pending
    );
    let trial = Trial {
        binding,
        driver,
        host,
        client,
        storage: (),
        root,
        directory,
    };
    poll("metadata after restart", || {
        let status = trial.driver.pump(binding).expect("metadata");
        (status.checked && status.idle).then_some(())
    });
    assert_eq!(trial.drive(), Progress::Applied);
    assert_eq!(
        trial
            .host
            .controls(&trial.driver)
            .drive_selection(binding, &trial.root),
        Ok(Progress::Uncertain)
    );
    assert_eq!(trial.drive(), Progress::Applied);
    let mut worker = trial.host.checkpoints(&trial.driver);
    let started = Instant::now();
    poll("recheck prior checkpoint", || {
        worker
            .recheck(binding, None)
            .expect("recheck")
            .then_some(())
    });
    let report = worker.recheck_progress().expect("report");
    assert_eq!(report.checked_bytes, report.wanted_bytes);
    // Time only the scan. The WAN sample counts the payload recovered, not missing pieces.
    if expected_verified != 0 {
        measure("recheck", expected_verified, started);
    }
    let sealed = trial.task().progress().expect("sealed selection");
    assert_eq!(report.wanted_bytes, sealed.wanted_bytes());
    assert_eq!(sealed.verified_bytes(), expected_verified);
    if expected_verified != 0 {
        assert_eq!(prior_task.desired(), Desired::Paused);
        trial.motion(
            client.resume(4, original.task, trial.task().control_version()),
            false,
        );
    } else {
        assert_eq!(prior_task.desired(), Desired::Run);
        assert_eq!(trial.drive(), Progress::Applied);
        let after = trial.task();
        assert_eq!(after.control_version(), prior_task.control_version());
        assert_eq!(after.writers().binding_paused(binding), Some(false));
        let status = trial
            .host
            .store
            .network_status(trial.host.history, binding)
            .expect("new binding");
        assert_eq!(status.latest, None);
        assert_eq!(status.published_settings(), NetworkSettings::CLOSED);
        assert_eq!(trial.driver.pump(binding).expect("closed").network_bytes, 0);
    }
    trial
}

#[test]
fn restart_after_an_empty_seal_checks_all_selected_bytes_without_claiming_them() {
    let (storage, id) = create(&[]);
    {
        let trial = attach(&storage.database.path(), storage._workspace.path(), id);
        let worker = trial.host.checkpoints(&trial.driver);
        let ito_runtime::Periodic::Captured(empty) = worker.periodic(trial.binding).expect("seal")
        else {
            panic!("first capture deferred");
        };
        assert!(empty.verified().iter().all(|bit| !bit));
        policy(&trial, false);
        trial.driver.close().expect("close writer");
        trial.host.close();
    }
    let trial = restart_route(&storage, id, |driver| driver);
    let progress = trial.task().progress().expect("sealed selection");
    assert_eq!(progress.wanted_bytes(), peer::payload().len() as u64);
    assert_eq!(progress.verified_bytes(), 0);
    owned(storage, trial).retire();
}
