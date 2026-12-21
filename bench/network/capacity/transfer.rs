//! Require actual socket traffic and one verified piece per session before
//! reporting activation. Keep every payload pin until durable removal.

use super::{Client, Host, Root, Task};
use ito_contracts::selection::verify_selection;
use ito_domain::{Binding, FileId, FileManifest, ManifestId, RequestId, Selection};
use ito_fs::WriteHandle;
use ito_libtorrent::{DriverError, Libtorrent, LoopbackPeer, LoopbackSwarm};
use ito_ports::{
    acceptance::{Command, EngineService, Request, Select},
    control::Progress,
    files::SelectionInput,
};
use std::time::{Duration, Instant};

type Driver = Libtorrent<WriteHandle>;

// probe_seed's gated and secure-a modes expose only this interior piece.
const AVAILABLE: u32 = 4;
const RATE: u32 = 256 * 1024;

fn until<T>(mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        if let Some(result) = poll() {
            return result;
        }
        assert!(Instant::now() < deadline, "transfer stalled");
        std::thread::yield_now();
    }
}

pub(super) struct Endpoint {
    task: Task,
    client: Client,
    swarm: bool,
    port: u16,
    magnet: String,
}

impl Endpoint {
    pub(super) fn new(task: Task, client: Client, swarm: bool, port: u16, magnet: String) -> Self {
        Self {
            task,
            client,
            swarm,
            port,
            magnet,
        }
    }

    pub(super) fn reserve(&self, host: &Host) -> Result<Driver, DriverError> {
        let execution = self.task.execution();
        let download = self.task.download();
        let manifest = ManifestId::new(execution.task.get()).expect("layout");
        if self.swarm {
            let network = LoopbackSwarm::new(&[self.port], RATE, RATE)?;
            Driver::from_swarm(
                execution.session,
                host.history,
                download,
                manifest,
                self.magnet.clone(),
                network,
                256,
            )
        } else {
            let peer = LoopbackPeer::new(self.port).expect("seed port");
            Driver::from_magnet(
                execution.session,
                host.history,
                download,
                manifest,
                self.magnet.clone(),
                peer,
                256,
            )
        }
    }

    pub(super) fn dispatch(self, driver: Driver, host: &Host, root: &Root) -> Transfer {
        let task_id = self.task.execution().task;
        let attempt = host
            .delivery(&driver)
            .dispatch_files(task_id, root)
            .expect("dispatch");
        let task = host.snapshot(self.client.scope, task_id);
        let binding = task.writers().bindings().next().expect("bound");
        assert_eq!(binding.attempt, attempt);
        Transfer {
            driver,
            binding,
            swarm: self.swarm,
            client: self.client,
        }
    }
}

pub(super) struct Transfer {
    driver: Driver,
    client: Client,
    binding: Binding,
    swarm: bool,
}

impl Transfer {
    fn drive(&self, host: &Host) -> Progress {
        let controls = host.controls(&self.driver);
        until(|| match controls.drive(self.binding).expect("control") {
            Progress::Uncertain | Progress::Paging | Progress::Stopping => None,
            result => Some(result),
        })
    }

    pub(super) fn await_metadata(&self) -> FileManifest {
        until(|| {
            let observed = match self.driver.pump(self.binding) {
                Err(DriverError::Pending) => return None,
                other => other.expect("metadata"),
            };
            assert_eq!(observed.network_bytes, 0);
            assert!(!observed.transferring);
            (observed.checked && observed.idle).then_some(observed.manifest)
        })
    }

    pub(super) fn select(&self, host: &Host, root: &Root) {
        let layout = self.await_metadata();
        let file = FileId::new(2).expect("middle file");
        let choice = Selection::new(&layout, layout.manifest_id(), &[file]).expect("selection");
        let task_id = self.binding.attempt.execution.task;
        let request = Request {
            scope: self.client.scope,
            window: self.client.window,
            command: Command::Select(Select {
                task: task_id,
                request: RequestId::new(2).expect("request"),
                expected: host.snapshot(self.client.scope, task_id).control_version(),
            }),
        };
        let input = SelectionInput::new(self.binding, choice).expect("bounded choice");
        let (_, task) = verify_selection(host, root, &self.driver, request, input, |sent| {
            assert_eq!(sent, Progress::Uncertain);
            Ok(self.drive(host))
        });
        self.driver
            .start_transfer(&task)
            .expect("open payload gate");
    }

    pub(super) fn verify(&self) {
        until(|| {
            let observed = self.driver.pump(self.binding).expect("transfer");
            if !observed.idle || !self.driver.have(self.binding, AVAILABLE).expect("verified") {
                return None;
            }
            assert!(observed.checked && observed.transferring && !observed.needs_recheck);
            assert_eq!(observed.network_bytes, observed.manifest.piece_length());
            if self.swarm {
                let network = self.driver.swarm(self.binding).expect("network");
                assert_ne!(network.listen_port, 0);
                assert_eq!(network.encrypted_peers, 1);
                assert_eq!(network.incoming_peers, 0);
                assert_eq!(network.uploaded_bytes, 0);
            }
            Some(())
        })
    }

    pub(super) fn retire(self, host: &Host, root: &Root) {
        let task_id = self.binding.attempt.execution.task;
        let task = host.snapshot(self.client.scope, task_id);
        let request = self.client.remove(3, task_id, task.control_version());
        host.service.submit(request).expect("remove");
        assert_eq!(self.drive(host), Progress::Drained);
        assert_eq!(host.files(root).release(task_id), Ok(true));
        self.driver.close().expect("join session");
    }
}
