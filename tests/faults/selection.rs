//! Kill the issuing host before or after a refusal. Recovery must inspect
//! only unresolved actions and never reacquire a send right for a refusal.
#![cfg(any(target_os = "linux", target_os = "macos", windows))]

#[path = "selection/driver.rs"]
mod driver;
#[path = "selection/interruption.rs"]
mod interruption;
#[path = "selection/process.rs"]
mod process;
#[path = "selection/rejection.rs"]
mod rejection;

use driver::{Driver, ENABLED};
use ito_contracts::{Client, Database, Host, Totals};
use ito_domain::{
    Binding, BindingId, FileId, FileManifest, LayoutEntry, ManifestId, RequestId, Selection,
    SelectionKey, SelectionStatus, Task,
};
use ito_fs::Root;
use ito_ports::{
    acceptance::{Command, Request, Select},
    control::{Action, ActionKind, ControlStore, Pending, Progress, SelectionControlStore},
    files::{FileKind, FileRoot, PayloadLease, SelectionInput, Target},
    store::{History, StoreFailure},
};
use ito_runtime::WorkerError;
use rusqlite::params;
use std::sync::RwLock;

// A sibling starting a process can briefly retain the same open file
// description until exec. Allow concurrent launches, but keep them out
// of the final close and immediate exclusive handoff in these tests.
static ISSUER_STARTS: RwLock<()> = RwLock::new(());

fn file(number: u64) -> FileId {
    FileId::new(number).expect("file")
}

fn choice() -> Selection {
    let manifest_id = ManifestId::new(77).expect("manifest");
    let manifest = FileManifest::new(
        manifest_id,
        4,
        &[
            LayoutEntry::Payload {
                file_id: file(8),
                bytes: 3,
            },
            LayoutEntry::Padding { bytes: 1 },
            LayoutEntry::Payload {
                file_id: file(3),
                bytes: 5,
            },
        ],
    )
    .expect("layout");
    Selection::new(&manifest, manifest_id, &[file(3)]).expect("select last slot")
}

// This independent connection must see transaction B before the writer acts.
fn issued(db: &Database, history: History, binding: Binding, key: SelectionKey) -> Action {
    let control_id = db
        .reader()
        .query_row(
            "SELECT control_id FROM control_actions WHERE kind='select' AND state='dispatching'
             AND issued_epoch=?1 AND execution_id=?2 AND binding_id=?3
             AND manifest_id=?4 AND selection_version=?5",
            params![
                history.epoch.get(),
                binding.attempt.execution.id.get(),
                binding.id.get(),
                key.manifest_id.get(),
                key.selection_version.get()
            ],
            |row| row.get(0),
        )
        .expect("committed selection delivery");
    Action {
        history,
        binding,
        id: control_id,
        kind: ActionKind::Select(key),
        legacy_stop_attempt: None,
    }
}

fn assert_single_action(db: &Database, action: Action, expected: &str) {
    let sql = "SELECT count(*), sum(control_id=?1 AND state=?2),
                      (SELECT count(*) FROM payload_claims)
               FROM control_actions WHERE kind='select'";
    let observed: (u64, u64, u64) = db
        .reader()
        .query_row(sql, params![action.id, expected], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .expect("selection delivery and claims");
    assert_eq!(observed, (1, 1, 1));
}

fn bind(host: &Host, client: Client, root: &Root, driver: &Driver) -> Binding {
    let base = Target {
        path: "edge".into(),
        kind: FileKind::Boundary,
    };
    let created = host
        .files(root)
        .create(client.create(1, 2, 3), &[base])
        .expect("base");
    let attempt = host
        .delivery(driver)
        .dispatch_files(created.task, root)
        .expect("writer");
    Binding {
        attempt,
        id: BindingId::new(9).expect("binding"),
    }
}

fn request(client: Client, current: &Task, number: u64) -> Request {
    Request {
        scope: client.scope,
        window: client.window,
        command: Command::Select(Select {
            request: RequestId::new(number).expect("request"),
            task: current.execution().task,
            expected: current.control_version(),
        }),
    }
}

#[test]
fn killing_the_issuer_after_select_allows_only_inspection_of_the_original_action() {
    if process::is_issuer() {
        process::issue();
        #[cfg(windows)]
        println!("{}", ito_contracts::crash::NORMAL_EXIT);
        return;
    }
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let history = host.history;
    let (dir, root) = ito_contracts::managed_root(history.profile);
    let driver = Driver::new(host.session);
    let binding = bind(&host, client, &root, &driver);
    let task = binding.attempt.execution.task;
    let request = request(client, &host.snapshot(client.scope, task), 2);
    let input = SelectionInput::new(binding, choice()).expect("selection");
    let key = input.choice().key();
    let receipt = host
        .files(&root)
        .select(request.clone(), input.clone())
        .expect("reserve");
    let pending = host.snapshot(client.scope, task);
    assert_eq!(pending.selection(), Some(SelectionStatus::Pending(key)));
    let totals = db.totals();

    // The independent receiver holds its own pins. Neither process passes
    // raw descriptors or native paths in the selection request.
    let (_, group, payloads) = host
        .store
        .selection_files(history, binding, key)
        .expect("targets");
    let lease = PayloadLease::acquire(&root, group.clone(), payloads).expect("receiver pins");
    root.close();
    host.close();
    let (issuer, message) = process::intercept(&db.path(), dir.path(), task);
    let action = issued(&db, history, binding, key);
    assert_eq!(message, process::frame(action, &ENABLED));
    driver.apply(action, lease.into_handle());
    issuer.kill();
    assert_single_action(&db, action, "dispatching");

    let host = db.reopen_after_kill();
    let root = ito_contracts::crash::register_after_kill(dir.path(), history.profile);
    assert_eq!(root.drain(&group).err(), Some(StoreFailure::Busy));
    assert_eq!(host.files(&root).select(request, input), Ok(receipt));
    assert_single_action(&db, action, "uncertain");
    let worker = host.controls(&driver);
    for expected in [
        Ok(Progress::Uncertain),          // no answer
        Ok(Progress::Uncertain),          // accepted, no readback
        Err(WorkerError::UnmatchedReply), // partial vector
        Err(WorkerError::UnmatchedReply), // correct vector, wrong action
    ] {
        let facts = host
            .store
            .control_snapshot(history, binding)
            .expect("recover");
        assert_eq!(facts.pending, Some(Pending::Inspect { action, offset: 0 }));
        assert_eq!(worker.drive_selection(binding, &root), expected);
        assert_eq!(host.snapshot(client.scope, task), pending);
        assert_eq!(db.totals(), totals);
        assert_single_action(&db, action, "uncertain");
    }

    assert_eq!(
        worker.drive_selection(binding, &root),
        Ok(Progress::Applied)
    );
    let confirmed = host.snapshot(client.scope, task);
    assert_eq!(confirmed.selection(), Some(SelectionStatus::Confirmed(key)));
    assert_eq!(confirmed.revision().get(), receipt.revision.get() + 1);
    assert_eq!(confirmed.control_version(), receipt.control_version);
    assert_eq!(worker.drive_selection(binding, &root), Ok(Progress::Idle));
    assert_eq!(driver.inspections(), 5);
    assert_single_action(&db, action, "applied");
    let after = Totals {
        events: totals.events + 1,
        ..totals
    };
    assert_eq!(db.totals(), after);
    host.close();
    let reopened = db.reopen();
    assert_eq!(reopened.snapshot(client.scope, task), confirmed);
    assert_eq!(
        reopened.controls(&driver).drive(binding),
        Ok(Progress::Idle)
    );
    let _handoff = ISSUER_STARTS.write().expect("no issuer starting");
    driver.close();
    root.drain(&group).expect("all pins closed").close();
}
