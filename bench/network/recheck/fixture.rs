//! Exercise the real managed admission, pause and selection contracts
//! with a deterministic offline torrent. No external peers participate.

use crate::{LENGTH, Scenario, Stage, TIMEOUT, probe::Probe};
use ito_contracts::{Client, Host, selection::verify_selection};
use ito_domain::{Binding, FileId, ManifestId, RequestId, Selection, SelectionStatus, Task};
use ito_fs::Root;
use ito_libtorrent::{Libtorrent, Observation, PieceState};
use ito_ports::{
    acceptance::{Command, EngineService, Request, Select},
    control::Progress,
    files::{FileKind, SelectionInput, Target},
};
use std::{path::Path, time::Instant};

fn file(slot: u64) -> FileId {
    FileId::new(slot).expect("one-based payload slot")
}

pub(super) struct Trial {
    pub(super) probe: Probe,
    pub(super) binding: Binding,
    pub(super) host: Host,
    pub(super) root: Root,
    pub(super) client: Client,
    pub(super) next: Selection,
}

impl Trial {
    pub(super) fn open(host: Host, path: &Path, scenario: Scenario, stage: Stage) -> Self {
        let root = Root::register(path, host.history.profile).expect("register container");
        let client = host.client(1);
        let metadata = std::fs::read("recheck.torrent").expect("synthetic metadata");
        let (info, _) = ito_libtorrent::sources::Metainfo::extract(&metadata).expect("fixture");
        let created = host
            .files(&root)
            .create_with_metainfo(
                client.create(1, 2, 3),
                &[
                    Target {
                        path: "boundary".into(),
                        kind: FileKind::Boundary,
                    },
                    Target {
                        path: "checkpoint".into(),
                        kind: FileKind::Control,
                    },
                ],
                info.metainfo_bytes(),
            )
            .expect("base group");
        let task = host.snapshot(client.scope, created.task);
        let driver = Libtorrent::new(
            host.session,
            host.history,
            task.download(),
            ManifestId::new(71).expect("manifest"),
            info.into_bytes(),
            256,
        )
        .expect("driver");
        let probe = Probe::new(driver, scenario, stage);
        let attempt = host
            .delivery(&probe)
            .dispatch_files(created.task, &root)
            .expect("managed create");
        let current = host.snapshot(client.scope, created.task);
        let binding = current.writers().bindings().next().expect("binding");
        assert_eq!(binding.attempt, attempt);
        let layout = settled(&probe, binding).manifest;
        assert_eq!(layout.slot_count(), 4);
        assert_eq!(layout.total_bytes(), LENGTH + u64::from(scenario.width));
        assert_eq!(layout.piece_length(), u64::from(scenario.width));
        let first = Selection::new(&layout, layout.manifest_id(), &[file(1), file(2), file(3)])
            .expect("initial group");
        let files = match scenario.retained_percent {
            0 => vec![file(4)],
            25 => vec![file(1)],
            75 => vec![file(1), file(2)],
            _ => panic!("unexpected retention"),
        };
        let next = first
            .replace(first.manifest_id(), first.selection_version(), &files)
            .expect("replacement");
        let trial = Self {
            probe,
            binding,
            host,
            root,
            client,
            next,
        };
        trial.seed(first, scenario);
        trial
    }

    fn seed(&self, first: Selection, scenario: Scenario) {
        let (_, selected) = verify_selection(
            &self.host,
            &self.root,
            &self.probe.driver,
            self.request(2),
            SelectionInput::new(self.binding, first).expect("initial pins"),
            |sent| {
                assert_eq!(sent, Progress::Uncertain);
                self.confirm();
                Ok(Progress::Applied)
            },
        );
        for piece in 0..scenario.pieces() {
            let bytes = crate::integrity::block_data(scenario, piece);
            self.probe
                .driver
                .submit_piece(&selected, piece, bytes)
                .expect("submit");
            let observed = settled(&self.probe, self.binding);
            assert_eq!(observed.piece, PieceState::Idle);
            assert_eq!(self.probe.driver.have(self.binding, piece), Ok(true));
        }
        self.host
            .service
            .submit(
                self.client
                    .pause(3, selected.execution().task, selected.control_version()),
            )
            .expect("pause");
        self.confirm();
        assert!(settled(&self.probe, self.binding).paused);

        let input = SelectionInput::new(self.binding, self.next.clone()).expect("next pins");
        self.host
            .files(&self.root)
            .select(self.request(4), input)
            .expect("replace choice");
        let task = self.task();
        assert_eq!(
            task.selection(),
            Some(SelectionStatus::Pending(self.next.key()))
        );
        self.host
            .service
            .submit(
                self.client
                    .resume(5, task.execution().task, task.control_version()),
            )
            .expect("prioritize select");
    }

    pub(super) fn task(&self) -> Task {
        self.host
            .snapshot(self.client.scope, self.binding.attempt.execution.task)
    }

    fn request(&self, serial: u64) -> Request {
        Request {
            scope: self.client.scope,
            window: self.client.window,
            command: Command::Select(Select {
                task: self.binding.attempt.execution.task,
                expected: self.task().control_version(),
                request: RequestId::new(serial).expect("request"),
            }),
        }
    }

    pub(super) fn start(&self) {
        assert_eq!(
            self.host
                .controls(&self.probe.driver)
                .drive_selection(self.binding, &self.root),
            Ok(Progress::Uncertain)
        );
    }

    pub(super) fn confirm(&self) {
        let controls = self.host.controls(&self.probe.driver);
        let started = Instant::now();
        loop {
            match controls.drive(self.binding).expect("readback") {
                Progress::Uncertain => assert!(started.elapsed() < TIMEOUT),
                step => {
                    assert_eq!(step, Progress::Applied);
                    return;
                }
            }
        }
    }
}

fn settled(probe: &Probe, binding: Binding) -> Observation {
    let start = Instant::now();
    loop {
        let snapshot = probe.driver.pump(binding).expect("service disk");
        assert_eq!(snapshot.network_bytes, 0);
        if snapshot.checked && snapshot.idle {
            return snapshot;
        }
        assert!(start.elapsed() < TIMEOUT);
    }
}
