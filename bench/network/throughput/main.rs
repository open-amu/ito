//! One real encrypted writer per process. The supervisor owns the private
//! directory, the deadlines on both pipes and the final byte comparison.

mod transfer;

use ito_contracts::{Client, Database, Host, selection::verify_selection};
use ito_domain::{Binding, FileId, ManifestId, RequestId, Selection, Task};
use ito_fs::{Root, WriteHandle};
use ito_libtorrent::{DriverError, Libtorrent, LoopbackSwarm};
use ito_ports::{
    acceptance::{Command, EngineService, Request, Select},
    control::Progress,
    files::{FileKind, SelectionInput, Target},
};
use std::time::{Duration, Instant};

const MIB: u32 = 1 << 20;
const LENGTH: u64 = 64 * MIB as u64;
const RATE: u32 = 512 * MIB;

fn poll<T>(operation: &str, mut next: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = next() {
            return value;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "{operation} timed out"
        );
    }
}

struct Trial {
    driver: Libtorrent<WriteHandle>,
    binding: Binding,
    root: Root,
    client: Client,
    host: Host,
}

impl Trial {
    fn open(host: Host, port: u16, magnet: String) -> Self {
        let path = std::env::current_dir().expect("workspace");
        assert!(path.read_dir().expect("private directory").next().is_none());
        let root = Root::register(&path, host.history.profile).expect("register");
        let client = host.client(1);
        let receipt = host
            .files(&root)
            .create(
                client.create(1, 2, 3),
                &[
                    Target {
                        path: "edge".into(),
                        kind: FileKind::Boundary,
                    },
                    Target {
                        path: "checkpoint".into(),
                        kind: FileKind::Control,
                    },
                ],
            )
            .expect("reserve");
        let task = host.snapshot(client.scope, receipt.task);
        let driver = Libtorrent::from_swarm(
            host.session,
            host.history,
            task.download(),
            ManifestId::new(71).expect("manifest"),
            magnet,
            LoopbackSwarm::new(&[port], RATE, RATE).expect("host limit"),
            256,
        )
        .expect("prepare");
        let attempt = host
            .delivery(&driver)
            .dispatch_files(receipt.task, &root)
            .expect("dispatch");
        let current = host.snapshot(client.scope, receipt.task);
        let binding = current.writers().bindings().next().expect("writer");
        assert_eq!(binding.attempt, attempt);
        Self {
            driver,
            binding,
            root,
            client,
            host,
        }
    }

    fn task(&self) -> Task {
        self.host
            .snapshot(self.client.scope, self.binding.attempt.execution.task)
    }

    fn control(&self) -> Progress {
        let controls = self.host.controls(&self.driver);
        poll("control", || {
            let progress = controls.drive(self.binding).expect("inspect");
            (!matches!(
                progress,
                Progress::Uncertain | Progress::Paging | Progress::Stopping
            ))
            .then_some(progress)
        })
    }

    fn select(&self, width: u32) -> Task {
        let layout = poll("metadata", || {
            let sample = match self.driver.pump(self.binding) {
                Err(DriverError::Pending) => return None,
                result => result.expect("discovery"),
            };
            assert_eq!(sample.network_bytes, 0);
            assert!(!sample.transferring);
            (sample.checked && sample.idle).then_some(sample.manifest)
        });
        assert_eq!((layout.slot_count(), layout.total_bytes()), (1, LENGTH));
        assert_eq!(layout.piece_length(), u64::from(width));
        let choice = Selection::new(
            &layout,
            layout.manifest_id(),
            &[FileId::new(1).expect("file")],
        )
        .expect("full selection");
        let request = Request {
            scope: self.client.scope,
            window: self.client.window,
            command: Command::Select(Select {
                task: self.binding.attempt.execution.task,
                request: RequestId::new(2).expect("request"),
                expected: self.task().control_version(),
            }),
        };
        let (_, task) = verify_selection(
            &self.host,
            &self.root,
            &self.driver,
            request,
            SelectionInput::new(self.binding, choice).expect("input"),
            |sent| {
                assert_eq!(sent, Progress::Uncertain);
                Ok(self.control())
            },
        );
        task
    }

    fn close(self) {
        let task = self.task();
        let task_id = task.execution().task;
        self.host
            .service
            .submit(self.client.remove(3, task_id, task.control_version()))
            .expect("remove");
        assert_eq!(self.control(), Progress::Drained);
        assert_eq!(self.host.files(&self.root).release(task_id), Ok(true));
        self.driver.close().expect("close");
        self.host.close();
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let width: u32 = args.next().expect("piece").parse().expect("piece size");
    assert!([MIB, MIB * 4].contains(&width));
    let port = args.next().expect("source").parse().expect("port");
    let magnet = args.next().expect("magnet");
    assert!(args.next().is_none());
    let database = Database::temporary();
    let trial = Trial::open(database.create(), port, magnet);
    let task = trial.select(width);
    trial.transfer(&task, (LENGTH / u64::from(width)) as u32);
    trial.close();
    assert_eq!(database.totals().claims, 0);
}
