//! Only a checked file group can cross from acceptance to delivery. Observe
//! both the independent database and the real files after each boundary.
#![cfg(any(target_os = "linux", target_os = "macos", windows))]

#[path = "files/admission.rs"]
mod admission;
#[path = "files/credentials.rs"]
mod credentials;
#[path = "files/dispatch.rs"]
mod dispatch;
#[path = "files/displaced.rs"]
mod displaced;
#[cfg(unix)]
#[path = "files/folder.rs"]
mod folder;
#[path = "files/identity.rs"]
mod identity;
#[path = "files/leases.rs"]
mod leases;
#[path = "files/legacy.rs"]
mod legacy;
#[path = "files/metainfo.rs"]
mod metainfo;
#[path = "files/preselection.rs"]
mod preselection;
#[path = "files/sources.rs"]
mod sources;

use ito_contracts::{Client, Database, Host, ManagedDir, Offline, Totals, managed::targets};
use ito_domain::{Binding, BindingId, CreateAttempt, Download, Session};
use ito_fs::{Root, WriteHandle};
use ito_ports::{
    acceptance::{EngineService, Receipt},
    control::{Child, ControlStore, Outcome, Progress, Proposal, Report},
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    files::{FileRoot, FileStore, ManagedDriver, Manifest},
    session::DriverSession,
    store::StoreFailure,
};
use ito_runtime::{ServiceError, WorkerError};
use rusqlite::Connection;
use std::{fs, num::NonZeroU64, sync::Mutex};

fn setup() -> (Database, Host, Client, ManagedDir, Root) {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let (dir, root) = ito_contracts::managed_root(host.history.profile);
    (db, host, client, dir, root)
}

fn accepted(host: &Host, client: Client, root: &Root) -> (Receipt, Manifest) {
    let receipt = host
        .files(root)
        .create(client.create(1, 2, 3), &targets())
        .expect("accept group");
    let group = host
        .store
        .manifest(host.history, receipt.task)
        .expect("complete group");
    (receipt, group)
}

fn counts(db: &Database) -> (usize, usize, usize) {
    db.reader()
        .query_row(
            "SELECT (SELECT count(*) FROM file_manifests),
        (SELECT count(*) FROM artifacts),(SELECT count(*) FROM file_claims)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("independent read")
}

struct Driver {
    expected: [ito_ports::files::Target; 2],
    registered: Option<ito_ports::sources::ContentId>,
    session: Session,
    held: Mutex<Option<WriteHandle>>,
}

impl Driver {
    fn new(host: &Host) -> Self {
        Self {
            expected: targets(),
            registered: None,
            session: host.session,
            held: Mutex::default(),
        }
    }
    fn stop(&self) {
        self.held
            .lock()
            .expect("writer")
            .take()
            .expect("active")
            .close()
            .expect("flush");
    }
}
impl DriverSession for Driver {
    fn session(&self) -> Session {
        self.session
    }
}
impl CreateDriver for Driver {
    fn create(&self, _: CreateAttempt, _: Download) -> CreateEvidence {
        panic!("missing file authority")
    }
    fn inventory(&self, _: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        panic!("settled")
    }
}
impl ManagedDriver<WriteHandle> for Driver {
    fn content_id(&self) -> Option<ito_ports::sources::ContentId> {
        self.registered
    }

    fn create_files(
        &self,
        attempt: CreateAttempt,
        _: Download,
        manifest: &Manifest,
        mut writer: WriteHandle,
    ) -> CreateEvidence {
        assert!(
            manifest
                .artifacts
                .iter()
                .take(2)
                .map(|file| &file.target)
                .eq(&self.expected)
        );
        writer.write_all(0, b"kept").expect("authorized write");
        let previous = self.held.lock().expect("writer").replace(writer);
        assert!(previous.is_none());
        ito_contracts::writer(attempt, 9)
    }
}

fn remove(host: &Host, client: Client, receipt: Receipt) {
    host.service
        .submit(client.remove(2, receipt.task, receipt.control_version))
        .expect("remove");
}

fn drained(host: &Host, client: Client, attempt: CreateAttempt) {
    let binding = Binding {
        attempt,
        id: BindingId::new(9).expect("bound"),
    };
    let task = host.snapshot(client.scope, attempt.execution.task);
    let proposal = Proposal::for_binding(&task, binding).expect("stop");
    let action = host
        .store
        .begin_control(host.history, proposal)
        .expect("stop committed");
    let child = Child {
        lifetime: binding.id,
        native: NonZeroU64::MIN,
        stopped: true,
        closed: true,
        detached: true,
    };
    assert_eq!(
        host.store.record_control(
            host.history,
            Report {
                action,
                outcome: Outcome::stopping(vec![child])
            }
        ),
        Ok(Progress::Drained)
    );
}
