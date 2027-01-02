//! The managed worker must obey host contracts even without live peers.
//! Tests supply deterministic pieces and grant no endpoint access.

#[path = "libtorrent/address.rs"]
mod address;
#[path = "libtorrent/admission.rs"]
mod admission;
#[path = "libtorrent/checkpoint.rs"]
mod checkpoint;
#[path = "libtorrent/control.rs"]
mod control;
#[path = "libtorrent/formats.rs"]
mod formats;
#[path = "libtorrent/import_limits.rs"]
mod import_limits;
#[cfg(any(target_os = "macos", windows))]
#[path = "../faults/keychain.rs"]
mod keychain;
#[path = "../faults/lost_writer.rs"]
mod lost_writer;
#[path = "libtorrent/network.rs"]
mod network;
#[path = "../faults/restart/peer.rs"]
mod peer;
#[path = "libtorrent/pieces.rs"]
mod pieces;
#[path = "libtorrent/playback.rs"]
mod playback;
#[path = "libtorrent/profile.rs"]
mod profile;
#[path = "libtorrent/reselection.rs"]
mod reselection;
#[path = "libtorrent/sources.rs"]
mod sources;
#[path = "libtorrent/stop.rs"]
mod stop;

use ito_contracts::{
    Client, Database, Host, ManagedDir, managed::boundary_targets as targets,
    selection::verify_selection,
};
use ito_domain::{
    Binding, FileId, FileManifest, LayoutEntry, ManifestId, RequestId, Selection, Task, TaskId,
};
use ito_fs::{Root, WriteHandle};
use ito_libtorrent::{DriverError, Libtorrent, Observation, PieceState};
use ito_ports::{
    acceptance::{Command, EngineService, Request, Select},
    control::Progress,
    files::{FileKind, SelectionInput, Target},
};
use std::time::{Duration, Instant};

fn file(id: u64) -> FileId {
    FileId::new(id).expect("one-based slot")
}

fn wait<T>(mut step: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(done) = step() {
            return done;
        }
        assert!(Instant::now() < deadline, "unsettled native operation");
        std::thread::yield_now();
    }
}

fn register(host: &Host, task: &Task, metadata: &[u8], queue: usize) -> Libtorrent<WriteHandle> {
    // A test binary may run more tests than the eight instance slots.
    wait(|| {
        match Libtorrent::new(
            task.execution().session,
            host.history,
            task.download(),
            ManifestId::new(71).expect("layout"),
            metadata.to_vec(),
            queue,
        ) {
            Ok(driver) => Some(driver),
            Err(DriverError::Pending) => None,
            Err(error) => panic!("registration failed: {error:?}"),
        }
    })
}

fn dispatch(
    host: &Host,
    driver: &Libtorrent<WriteHandle>,
    root: &Root,
    client: Client,
    id: TaskId,
) -> (Binding, FileManifest) {
    let attempt = host
        .delivery(driver)
        .dispatch_files(id, root)
        .expect("dispatch");
    let task = host.snapshot(client.scope, id);
    let binding = task.writers().bindings().next().expect("verified lifetime");
    assert_eq!(binding.attempt, attempt);
    let manifest = wait(|| {
        let state = driver.pump(binding).expect("initial disk check");
        assert_eq!(state.network_bytes, 0);
        (state.checked && state.idle).then_some(state.manifest)
    });
    (binding, manifest)
}

struct Trial {
    driver: Libtorrent<WriteHandle>,
    binding: Binding,
    manifest: FileManifest,
    host: Host,
    client: Client,
    root: Root,
    dir: ManagedDir,
    db: Database,
}

impl Trial {
    fn new(metadata: Vec<u8>, queue: usize) -> Self {
        Self::registered(metadata, |host, task, bytes| {
            register(host, task, bytes, queue)
        })
    }

    fn registered(
        metadata: Vec<u8>,
        register: impl FnOnce(&Host, &Task, &[u8]) -> Libtorrent<WriteHandle>,
    ) -> Self {
        let db = Database::temporary();
        let host = db.create();
        let client = host.client(1);
        let dir = ManagedDir::new().expect("test directory");
        let root = Root::register(dir.path(), host.history.profile).expect("root");
        let (info, _) =
            ito_libtorrent::sources::Metainfo::extract(&metadata).expect("fixture metainfo");
        let first = host
            .files(&root)
            .create_with_metainfo(client.create(1, 2, 3), &targets(), info.metainfo_bytes())
            .expect("base claims");
        let task = host.snapshot(client.scope, first.task);
        let driver = register(&host, &task, info.metainfo_bytes().bytes());
        let (binding, manifest) = dispatch(&host, &driver, &root, client, first.task);
        Self {
            driver,
            binding,
            manifest,
            host,
            client,
            root,
            dir,
            db,
        }
    }

    fn snapshot(&self) -> Task {
        self.host
            .snapshot(self.client.scope, self.binding.attempt.execution.task)
    }

    fn request(&self, id: u64) -> Request {
        let task = self.snapshot();
        Request {
            scope: self.client.scope,
            window: self.client.window,
            command: Command::Select(Select {
                task: task.execution().task,
                expected: task.control_version(),
                request: RequestId::new(id).expect("request"),
            }),
        }
    }

    fn settle(&self) -> Observation {
        wait(|| {
            let state = self.driver.pump(self.binding).expect("disk operation");
            assert_eq!(state.network_bytes, 0);
            (state.idle && state.checked).then_some(state)
        })
    }

    fn choose(&self, ids: &[FileId]) -> Selection {
        Selection::new(&self.manifest, self.manifest.manifest_id(), ids).expect("metadata slots")
    }

    fn confirm(&self, ids: &[FileId]) -> Task {
        self.accept(2, self.choose(ids))
    }

    fn accept(&self, id: u64, choice: Selection) -> Task {
        let input = SelectionInput::new(self.binding, choice).expect("bounded selection");
        let (_, task) = verify_selection(
            &self.host,
            &self.root,
            &self.driver,
            self.request(id),
            input,
            |sent| {
                assert_eq!(sent, Progress::Uncertain);
                Ok(self.drive())
            },
        );
        task
    }

    fn drive(&self) -> Progress {
        let worker = self.host.controls(&self.driver);
        wait(|| {
            let step = worker.drive(self.binding).expect("single effect");
            (!matches!(
                step,
                Progress::Uncertain | Progress::Paging | Progress::Stopping
            ))
            .then_some(step)
        })
    }
}
