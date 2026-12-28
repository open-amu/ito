//! A writer that lost its torrent before upgrade cannot be restarted.
//! Its registered successor can still retire the dead writer without a send.

#[cfg(unix)]
#[path = "legacy/close.rs"]
mod close;
#[path = "legacy/recheck.rs"]
mod recheck;
#[path = "legacy/rejected.rs"]
mod rejected;

use super::*;
use ito_contracts::{Host, managed};
use ito_domain::{ManifestId, NetworkCapability, NetworkLimits, NetworkSettings, Selection};
use ito_fs::Root;
use ito_ports::{
    acceptance::{Command, Request, Select},
    control::{Proposal, SelectionControlStore},
    files::SelectionInput,
};
use ito_profile::TaskAction;
use ito_runtime::SystemClock;
use rusqlite::{Connection, config::DbConfig};

const LEGACY: &str =
    "profile::faults::legacy::a_missing_torrent_does_not_block_another_writer_or_clean_shutdown";

fn old_host(database: &Path, path: &Path, reject: bool) -> ! {
    let (store, lock) = ProcessLock::create(database, SystemClock).expect("create");
    let host = Host::from_store(store);
    let root = Root::register(path, host.history.profile).expect("root");
    let files = host.files(&root);
    let creator = host.client(1);
    let key = ProfileRequest::from_window(creator.window).expect("request");
    let created = files
        .create(
            creator.create(key.request_id().get(), 2, 3),
            &managed::boundary_targets(),
        )
        .expect("old admission");
    lock.register(host.session).expect("writer registration");
    let (_writer, binding) = managed::bind(&host, creator, &root, created);
    let client = host.client(1);
    let key = ProfileRequest::from_window(client.window).expect("request");
    let request = Request {
        scope: client.scope,
        window: client.window,
        command: Command::Select(Select {
            request: key.request_id(),
            task: created.task,
            expected: created.control_version,
        }),
    };
    let (info, _) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let manifest = ManifestId::new(71).expect("layout");
    let choice = Selection::new(
        &info.layout(manifest).expect("layout"),
        manifest,
        &[file(2)],
    )
    .expect("choice");
    let selected = files
        .select(
            request,
            SelectionInput::new(binding, choice).expect("binding"),
        )
        .expect("bound choice");
    if reject {
        let pending = host.snapshot(client.scope, created.task);
        let proposal = Proposal::for_binding(&pending, binding).expect("queued selection");
        host.store
            .reject_unpinned(host.history, proposal)
            .expect("reject before sending");
        let refused = host.snapshot(client.scope, created.task);
        assert!(refused.latest_selection().is_some());
        assert!(refused.selection().is_none());
    }
    owner::hold(selected, host.snapshot(client.scope, created.task))
}

fn kill_legacy(test: &str, reject: bool) -> (Database, ManagedDir, Barrier) {
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("private root");
        old_host(Path::new(&database), Path::new(&root), reject);
    }
    let db = Database::temporary();
    let root = ManagedDir::new().expect("private root");
    let first = owner::kill(&db.path(), root.path(), test, 0);
    // Reproduce v13's upgrade marker only in the stopped fixture. An actual
    // admission that intentionally omitted its torrent cannot be supplied.
    let fixture = Connection::open(db.path()).expect("fixture");
    fixture
        .set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
        .expect("fixture only");
    assert_eq!(
        fixture
            .execute(
                "UPDATE task_metainfo SET origin='legacy' WHERE task_id=?1 AND origin='absent'",
                [first.task.get()]
            )
            .expect("legacy marker"),
        1
    );
    (db, root, first)
}

#[test]
fn a_missing_torrent_does_not_block_another_writer_or_clean_shutdown() {
    let (db, root, first) = kill_legacy(LEGACY, false);
    let mut profile = reopen(&db.path(), root.path());
    let client = client(&profile);
    let old = verify_receipt(&client, &first);
    if !ProcessLock::is_supported() {
        eventually(|| client.blocker(old.task) == Ok(Some(TaskBlocker::ExitProof)));
        assert_eq!(
            client.task(old.task).expect("old").execution().id.get(),
            first.writer
        );
        assert_eq!(db.totals().claims, 1);
        return;
    }
    eventually(|| client.blocker(old.task) == Ok(Some(TaskBlocker::MissingMetainfo)));
    assert_eq!(
        TaskBlocker::MissingMetainfo.action(),
        TaskAction::SupplyMetainfo
    );
    let blocked = client.task(old.task).expect("old");
    assert_eq!(blocked.creation(), Creation::Ready);
    assert_ne!(blocked.execution().id.get(), first.writer);
    assert!(blocked.latest_selection().is_some());
    assert!(blocked.confirmed_selection().is_none());
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("other torrent");
    let second = client
        .create(request(&client), &info, &sources)
        .expect("other");
    client
        .select(
            request(&client),
            second.task,
            second.control_version,
            &[file(1)],
        )
        .expect("choose");
    eventually(|| running(&client.task(second.task).expect("independent writer")));
    // Permit only outbound TCP. This torrent has no endpoint, tracker or
    // discovery mechanism. Require a real confirmed activation on the sibling.
    assert!(sources.entries().is_empty());
    let policy = NetworkSettings::new(
        [NetworkCapability::OutboundTcp].into(),
        NetworkLimits::new(8, 65_536, 8_192).expect("bounded TCP"),
    )
    .expect("outbound");
    profile
        .configure_network(policy, Default::default())
        .expect("host confirmation");
    let reader = db.reader();
    let mut opened = reader
        .prepare(
            "SELECT 1 FROM network_sessions s JOIN bindings b USING(binding_id)
           JOIN executions x USING(execution_id)
         WHERE x.task_id=?1 AND x.active=1 AND b.active=1 AND s.slot='latest'
           AND s.phase='confirmed' AND s.stage='activate' AND s.session_mask!=0",
        )
        .expect("readback");
    eventually(|| opened.exists([second.task.get()]).expect("confirmed TCP"));
    assert!(!opened.exists([old.task.get()]).expect("old writer retired"));
    drop(opened);
    drop(reader);
    assert_eq!(client.task(old.task), Ok(blocked.clone()));
    assert_eq!(db.totals().claims, 2);
    assert_eq!(
        profile.close(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    supply(&db, root.path(), blocked, &info);
}

fn supply(db: &Database, root: &Path, blocked: Task, info: &Metainfo) {
    let mut profile = reopen(&db.path(), root);
    let client = client(&profile);
    let task = blocked.execution().task;
    let (wrong, _) = Metainfo::extract(&crate::admission::metadata(1)).expect("other layout");
    assert_eq!(
        client.supply_metainfo(task, &wrong),
        Err(ProfileError::Storage(StoreFailure::StalePlan))
    );
    assert_eq!(client.task(task), Ok(blocked.clone()));
    assert_eq!(client.supply_metainfo(task, info), Ok(()));
    eventually(|| client.blocker(task) == Ok(Some(TaskBlocker::MetainfoUnconfirmed)));
    assert_eq!(client.supply_metainfo(task, info), Ok(()));
    let scanned = client.task(task).expect("empty payload");
    assert_eq!(scanned.control_version(), blocked.control_version());
    assert!(scanned.rechecking());
    assert_eq!(scanned.checkpoint_serial(), None);
    assert!(scanned.confirmed_selection().is_some());
    let binding = scanned.writers().bindings().next().expect("new writer");
    assert_eq!(scanned.writers().binding_paused(binding), Some(true));
    // No independent exit proof is available on a same-process reopen.
    // This writer cannot finish its recheck, even with unlimited time.
    assert_eq!(
        profile.close(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    let mut profile = reopen(&db.path(), root);
    let client = super::client(&profile);
    eventually(|| client.blocker(task) == Ok(Some(TaskBlocker::MetainfoUnconfirmed)));
    let again = client.task(task).expect("untrusted replacement");
    assert_ne!(again.execution(), scanned.execution());
    assert_eq!(again.control_version(), scanned.control_version());
    assert_eq!(again.confirmed_selection(), scanned.confirmed_selection());
    assert!(again.rechecking());
    assert_eq!(again.checkpoint_serial(), None);
    client
        .remove(request(&client), task, scanned.control_version())
        .expect("remove without trusting the pieces");
    eventually(|| client.task(task).expect("tombstone").is_released());
    assert_eq!(db.totals().claims, 1);
    assert_eq!(
        profile.close(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
}
