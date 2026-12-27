//! The throughput and playback trials use the same SQLite admission,
//! managed file group, selection barrier and terminal claim release.

use ito_contracts::{Client, Host, selection::verify_selection};
use ito_domain::{Binding, CreateAttempt, FileId, ManifestId, RequestId, Selection, Task, TaskId};
use ito_fs::{PayloadHandle, Root, WriteHandle};
use ito_libtorrent::{DriverError, Libtorrent, LoopbackSwarm};
use ito_ports::{
    acceptance::{Command, EngineService, Request, Select},
    control::Progress,
    files::{FileKind, ManagedWrite, SelectionInput, Target},
};
use std::time::{Duration, Instant};

pub(super) const MIB: u32 = 1 << 20;
pub(super) const LENGTH: u64 = 64 * MIB as u64;

pub(super) fn poll<T>(operation: &str, mut next: impl FnMut() -> Option<T>) -> T {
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

pub(super) struct Trial<W: ManagedWrite = WriteHandle> {
    pub(super) driver: Libtorrent<W>,
    pub(super) binding: Binding,
    pub(super) root: Root,
    pub(super) client: Client,
    pub(super) host: Host,
}

impl Trial {
    pub(super) fn open(host: Host, port: u16, magnet: String, download: u32, upload: u32) -> Self {
        let swarm = LoopbackSwarm::new(&[port], download, upload).expect("host limit");
        Self::with_swarm(host, magnet, swarm)
    }

    pub(super) fn with_swarm(host: Host, magnet: String, swarm: LoopbackSwarm) -> Self {
        Self::with_swarm_at(
            host,
            magnet,
            swarm,
            &std::env::current_dir().expect("workspace"),
        )
    }

    // Separate bindings may be active concurrently. Never change process-wide
    // working directories to choose a different managed root.
    pub(super) fn with_swarm_at(
        host: Host,
        magnet: String,
        swarm: LoopbackSwarm,
        path: &std::path::Path,
    ) -> Self {
        Self::dispatch(host, magnet, swarm, path, |host, driver, task, root| {
            host.delivery(driver)
                .dispatch_files(task, root)
                .expect("dispatch")
        })
    }
}

impl<W: ManagedWrite<Payload = PayloadHandle>> Trial<W> {
    pub(super) fn dispatch(
        host: Host,
        magnet: String,
        swarm: LoopbackSwarm,
        path: &std::path::Path,
        dispatch: impl FnOnce(&Host, &Libtorrent<W>, TaskId, &Root) -> CreateAttempt,
    ) -> Self {
        assert!(path.read_dir().expect("private directory").next().is_none());
        // The supervisor's Windows directory can inherit grants outside the host policy.
        #[cfg(windows)]
        let root = Root::create_and_register(&path.join("private"), host.history.profile)
            .expect("register");
        #[cfg(not(windows))]
        let root = Root::register(path, host.history.profile).expect("register");
        let client = host.client(1);
        let targets = [
            ("edge".into(), FileKind::Boundary),
            ("checkpoint".into(), FileKind::Control),
        ]
        .map(|(path, kind)| Target { path, kind });
        let receipt = host
            .files(&root)
            .create(client.create(1, 2, 3), &targets)
            .expect("reserve");
        let task = host.snapshot(client.scope, receipt.task);
        let driver = Libtorrent::from_swarm(
            host.session,
            host.history,
            task.download(),
            ManifestId::new(71).expect("manifest"),
            magnet,
            swarm,
            256,
        )
        .expect("prepare");
        let attempt = dispatch(&host, &driver, receipt.task, &root);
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

    pub(super) fn task(&self) -> Task {
        self.host
            .snapshot(self.client.scope, self.binding.attempt.execution.task)
    }

    pub(super) fn control(&self) -> Progress {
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

    pub(super) fn select(&self, width: u32) -> Task {
        self.select_bytes(width, LENGTH)
    }

    pub(super) fn select_bytes(&self, width: u32, bytes: u64) -> Task {
        self.select_files(width, 1, bytes)
    }

    pub(super) fn select_files(&self, width: u32, count: usize, bytes: u64) -> Task {
        let layout = poll("metadata", || {
            let sample = match self.driver.pump(self.binding) {
                Err(DriverError::Pending) => return None,
                result => result.expect("discovery"),
            };
            assert_eq!(sample.network_bytes, 0);
            assert!(!sample.transferring);
            (sample.checked && sample.idle).then_some(sample.manifest)
        });
        assert_eq!(layout.slot_count(), count);
        assert_eq!(layout.piece_length(), u64::from(width));
        let mut files = Vec::with_capacity(count);
        for slot in 1..=count {
            let file_id = FileId::new(slot as u64).expect("file");
            let span = layout.file(file_id).expect("payload");
            assert_eq!((span.driver_index(), span.length()), (slot - 1, bytes));
            files.push(file_id);
        }
        let choice = Selection::new(&layout, layout.manifest_id(), &files).expect("full selection");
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

    pub(super) fn close(self, request: u64) {
        let task = self.task();
        let task_id = task.execution().task;
        self.host
            .service
            .submit(self.client.remove(request, task_id, task.control_version()))
            .expect("remove");
        assert_eq!(self.control(), Progress::Drained);
        assert_eq!(self.host.files(&self.root).release(task_id), Ok(true));
        self.driver.close().expect("close");
        self.host.close();
    }
}
