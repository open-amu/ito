//! Verify that identity, physical reservations, the control key and the
//! complete effective priorities must all agree before confirming a choice.
#![cfg(any(target_os = "linux", target_os = "macos"))]

#[path = "selection/admission.rs"]
mod admission;
#[path = "selection/checkpoint.rs"]
mod checkpoint;
#[path = "selection/discovery.rs"]
mod discovery;
#[path = "selection/driver.rs"]
mod driver;
#[path = "selection/handoff.rs"]
mod handoff;
#[path = "selection/interleaved.rs"]
mod interleaved;
#[path = "selection/interruption.rs"]
mod interruption;
#[path = "selection/ordering.rs"]
mod ordering;
#[path = "selection/playback.rs"]
mod playback;
#[path = "selection/recheck.rs"]
mod recheck;
#[path = "selection/recovery.rs"]
mod recovery;
#[path = "selection/rejection.rs"]
mod rejection;
#[path = "selection/windows.rs"]
mod windows;

use driver::Driver;
use ito_contracts::{Client, Database, Host, selection::verify_selection};
use ito_domain::{
    Binding, BindingId, FileId, FileManifest, LayoutEntry, ManifestId, RequestId, Selection,
    SelectionStatus, Task,
};
use ito_fs::Root;
use ito_ports::{
    acceptance::{Command, EngineService, Request, Select},
    control::{ControlStore, Outcome, Progress, Proposal, Report},
    files::{FileKind, SelectionInput, Target},
    store::StoreFailure,
};
use tempfile::TempDir;

fn file(n: u64) -> FileId {
    FileId::new(n).expect("file")
}

fn choice(files: &[FileId]) -> Selection {
    let key = ManifestId::new(71).expect("manifest");
    let content = FileManifest::new(
        key,
        4,
        &[
            LayoutEntry::Payload {
                file_id: file(u64::MAX),
                bytes: 3,
            },
            LayoutEntry::Padding { bytes: 1 },
            LayoutEntry::Payload {
                file_id: file(7),
                bytes: 5,
            },
        ],
    )
    .expect("trusted layout");
    Selection::new(&content, key, files).expect("files")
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

struct Trial {
    driver: Driver,
    binding: Binding,
    host: Host,
    client: Client,
    db: Database,
    root: Root,
    _dir: TempDir,
}

impl Trial {
    fn new() -> Self {
        let db = Database::temporary();
        let host = db.create();
        let client = host.client(1);
        let dir = tempfile::tempdir().expect("workspace");
        let root = Root::register(dir.path(), host.history.profile).expect("root");
        let first = host
            .files(&root)
            .create(client.create(1, 2, 3), &targets())
            .expect("auxiliaries");
        let driver = Driver::new(host.session);
        let attempt = host
            .delivery(&driver)
            .dispatch_files(first.task, &root)
            .expect("dispatch");
        let binding = Binding {
            attempt,
            id: BindingId::new(9).expect("writer"),
        };
        Self {
            driver,
            binding,
            host,
            client,
            db,
            root,
            _dir: dir,
        }
    }

    fn snapshot(&self) -> Task {
        self.host
            .snapshot(self.client.scope, self.binding.attempt.execution.task)
    }

    fn request(&self, number: u64) -> Request {
        let current = self.snapshot();
        Request {
            scope: self.client.scope,
            window: self.client.window,
            command: Command::Select(Select {
                task: current.execution().task,
                expected: current.control_version(),
                request: RequestId::new(number).expect("request"),
            }),
        }
    }

    fn input(&self, choice: Selection) -> SelectionInput {
        SelectionInput::new(self.binding, choice).expect("bounded")
    }

    fn counts(&self) -> (u64, u64, u64, u64) {
        self.db
            .reader()
            .query_row(
                "SELECT (SELECT count(*) FROM selections),
                    (SELECT count(*) FROM payloads),
                    (SELECT count(*) FROM payload_claims),
                    (SELECT count(*) FROM control_actions WHERE kind='select')",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("counts")
    }
}

#[test]
fn changing_sets_reuses_existing_objects_and_preserves_both_original_receipts() {
    let t = Trial::new();
    let initial = choice(&[file(u64::MAX)]);
    let request = t.request(2);
    let (receipt, _) = verify_selection(
        &t.host,
        &t.root,
        &t.driver,
        request,
        t.input(initial.clone()),
        Ok,
    );
    assert_eq!(t.counts(), (1, 1, 1, 1));
    assert_eq!(
        t.host.service.submit(request),
        Err(StoreFailure::InvalidPlan.into())
    );
    let next = initial
        .replace(
            initial.manifest_id(),
            initial.selection_version(),
            &[file(7), file(u64::MAX)],
        )
        .expect("add");
    verify_selection(
        &t.host,
        &t.root,
        &t.driver,
        t.request(3),
        t.input(next.clone()),
        Ok,
    );
    assert_eq!(t.counts(), (2, 2, 2, 2));
    let last = next
        .replace(next.manifest_id(), next.selection_version(), &[file(7)])
        .expect("remove prior file");
    verify_selection(&t.host, &t.root, &t.driver, t.request(4), t.input(last), Ok);
    let before = t.snapshot();
    assert_eq!(
        t.host.files(&t.root).select(request, t.input(initial)),
        Ok(receipt)
    );
    assert_eq!(
        t.host
            .files(&t.root)
            .select(request, t.input(choice(&[file(7)]))),
        Err(StoreFailure::RequestConflict.into())
    );
    assert!(
        t.host
            .files(&t.root)
            .create(t.client.create(1, 2, 3), &targets())
            .is_ok()
    );
    assert_eq!(t.snapshot(), before);
    assert_eq!(t.counts(), (3, 2, 2, 3));
    assert_eq!(t.driver.sends.get(), 3);
}
