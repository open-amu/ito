//! Every real peer operation uses the durable host path. Only the native
//! observation pump runs outside the control and selection protocols.

#[path = "../faults/checkpoint.rs"]
mod checkpoint;
#[path = "libtorrent_peer/layout.rs"]
mod layout;
#[path = "libtorrent_peer/seed.rs"]
mod seed;
#[path = "libtorrent_peer/slots.rs"]
mod slots;
#[path = "libtorrent_peer/swarm.rs"]
mod swarm;
#[path = "libtorrent_peer/transfer.rs"]
mod transfer;
// The isolated runner needs Linux network namespaces. Keep platform keychain
// linkage out of the portable peer contract binary.
#[cfg(target_os = "linux")]
#[path = "libtorrent_peer/wan.rs"]
mod wan;

use ito_contracts::{Client, Database, Host, ManagedDir, selection::verify_selection};
use ito_domain::{Binding, Desired, ManifestId, RequestId, Selection, Task};
use ito_fs::{Root, WriteHandle};
use ito_libtorrent::{DriverError, Libtorrent, LoopbackPeer, Observation};
use ito_ports::{
    acceptance::{Command, EngineService, Request, Select},
    control::Progress,
    files::{FileKind, FileStore, SelectionInput, Target},
};
use std::{
    net::{Ipv4Addr, TcpListener},
    path::PathBuf,
    time::{Duration, Instant},
};

fn corrupt_byte(file: &std::fs::File, offset: u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.write_all_at(&[0], offset).expect("external edit");
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        assert_eq!(file.seek_write(&[0], offset).expect("external edit"), 1);
    }
}

fn poll<T>(label: &str, mut step: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(result) = step() {
            return result;
        }
        assert!(Instant::now() < deadline, "unsettled {label}");
        std::thread::yield_now();
    }
}

// A single-process trial owns the profile. During a kill test the
// supervisor owns it so a child cannot delete the database or its files.
struct Profile {
    database: Database,
    _workspace: ManagedDir,
    _slot: slots::Slot,
}

struct Trial<D = Profile> {
    driver: Libtorrent<WriteHandle>,
    binding: Binding,
    client: Client,
    host: Host,
    root: Root,
    directory: PathBuf,
    storage: D,
}

fn targets() -> [Target; 2] {
    [
        Target {
            path: "edge".into(),
            kind: FileKind::Boundary,
        },
        Target {
            path: "checkpoint".into(),
            kind: FileKind::Control,
        },
    ]
}

impl Trial {
    fn new(peer: LoopbackPeer, magnet: String, queue_limit: usize) -> Self {
        Self::attach(|session, history, download, manifest| {
            Libtorrent::from_magnet(
                session,
                history,
                download,
                manifest,
                magnet,
                peer,
                queue_limit,
            )
            .expect("bind a peer source")
        })
    }

    fn attach(
        register: impl FnOnce(
            ito_domain::Session,
            ito_ports::store::History,
            ito_domain::Download,
            ManifestId,
        ) -> Libtorrent<WriteHandle>,
    ) -> Self {
        let slot = slots::Slot::acquire();
        let database = Database::temporary();
        let host = database.create();
        let client = host.client(1);
        let workspace = ManagedDir::new().expect("private root");
        let root = Root::register(workspace.path(), host.history.profile).expect("register");
        let receipt = host
            .files(&root)
            .create(client.create(1, 2, 3), &targets())
            .expect("base claims");
        let group = host
            .store
            .manifest(host.history, receipt.task)
            .expect("base manifest");
        let directory = workspace.path().join(group.name());
        let task = host.snapshot(client.scope, receipt.task);
        let driver = register(
            host.session,
            host.history,
            task.download(),
            ManifestId::new(71).expect("layout"),
        );
        assert_eq!(
            ito_ports::network::NetworkDriver::network_capabilities(&driver),
            None
        );
        let attempt = host
            .delivery(&driver)
            .dispatch_files(receipt.task, &root)
            .expect("dispatch");
        let task = host.snapshot(client.scope, receipt.task);
        let binding = task
            .writers()
            .bindings()
            .next()
            .expect("discovery owns base pins");
        assert_eq!(binding.attempt, attempt);
        assert_eq!(task.selection(), None);
        layout::check_empty(&directory, 0);
        Self {
            driver,
            binding,
            client,
            host,
            root,
            directory,
            storage: Profile {
                database,
                _workspace: workspace,
                _slot: slot,
            },
        }
    }
}

impl<D> Trial<D> {
    fn task(&self) -> Task {
        self.host
            .snapshot(self.client.scope, self.binding.attempt.execution.task)
    }

    fn drive(&self) -> Progress {
        self.drive_binding(&self.driver, self.binding)
    }

    fn drive_binding(&self, driver: &Libtorrent<WriteHandle>, binding: Binding) -> Progress {
        let controls = self.host.controls(driver);
        poll("control", || {
            let step = controls.drive(binding).expect("drive binding");
            (!matches!(
                step,
                Progress::Uncertain | Progress::Paging | Progress::Stopping
            ))
            .then_some(step)
        })
    }

    fn select_request(&self, request: u64) -> Request {
        let task = self.task();
        Request {
            scope: self.client.scope,
            window: self.client.window,
            command: Command::Select(Select {
                task: task.execution().task,
                request: RequestId::new(request).expect("selection request"),
                expected: task.control_version(),
            }),
        }
    }

    fn select(&self, choice: Selection) -> Task {
        let input = SelectionInput::new(self.binding, choice).expect("bounded choice");
        let (_, task) = verify_selection(
            &self.host,
            &self.root,
            &self.driver,
            self.select_request(2),
            input,
            |sent| {
                assert_eq!(sent, Progress::Uncertain);
                assert_eq!(
                    self.driver.start_transfer(&self.task()),
                    Err(DriverError::Unauthorized)
                );
                Ok(self.drive())
            },
        );
        task
    }

    fn motion(&self, request: Request, paused: bool) -> Task {
        let receipt = self.host.service.submit(request).expect("intent");
        assert_eq!(self.drive(), Progress::Applied);
        let observed = self.task();
        assert_eq!(
            observed.writers().binding_paused(self.binding),
            Some(paused)
        );
        assert_eq!(observed.control_version(), receipt.control_version);
        assert_eq!(observed.revision().get(), receipt.revision.get() + 1);
        observed
    }
}

impl Trial {
    fn drain(&self) {
        let task = self.task();
        let task_id = task.execution().task;
        let request = self.client.remove(99, task_id, task.control_version());
        self.host.service.submit(request).expect("remove");
        assert_eq!(self.task().desired(), Desired::Removed);
        assert_eq!(self.storage.database.stops(), [self.binding.id.get()]);
        let files = self.host.files(&self.root);
        assert_eq!(files.release(task_id), Ok(false));
        assert_eq!(self.drive(), Progress::Drained);
        assert_eq!(self.driver.pump(self.binding), Err(DriverError::Closed));
    }

    fn release(self) {
        let task_id = self.binding.attempt.execution.task;
        let files = self.host.files(&self.root);
        assert_eq!(files.release(task_id), Ok(true));
        assert!(self.task().is_released());
        assert_eq!(self.storage.database.totals().claims, 0);
        self.driver.close().expect("join session");
        self.host.close();
    }

    fn retire(self) {
        self.drain();
        self.release();
    }
}

#[test]
fn an_unresponsive_peer_cannot_prevent_pause_resume_or_removal_before_metadata() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("silent loopback peer");
    let peer = LoopbackPeer::new(listener.local_addr().expect("peer").port()).expect("port");
    let trial = Trial::new(
        peer,
        format!("magnet:?xt=urn:btih:{}", "ab".repeat(20)),
        256,
    );
    let pending = || assert_eq!(trial.driver.pump(trial.binding), Err(DriverError::Pending));
    assert!(matches!(
        trial.driver.transfer_waiter(trial.binding),
        Err(DriverError::Pending)
    ));
    pending();
    let task = trial.task();
    let task_id = task.execution().task;
    let paused = trial.motion(trial.client.pause(2, task_id, task.control_version()), true);
    pending();
    trial.motion(
        trial.client.resume(3, task_id, paused.control_version()),
        false,
    );
    pending();
    layout::check_empty(&trial.directory, 0);
    trial.retire();
}
