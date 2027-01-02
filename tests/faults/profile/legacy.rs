//! A writer that lost its torrent before upgrade cannot be restarted.
//! Its registered successor can still retire the dead writer without a send.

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
    let root = Root::register_downloads(path, host.history.profile).expect("root");
    let files = host.files(&root);
    let creator = host.client(1);

    let created = files
        .create(
            creator.create(creator.window.request_id().expect("request").get(), 2, 3),
            &managed::boundary_targets(),
        )
        .expect("old admission");
    lock.register(host.session).expect("writer registration");
    let (_writer, binding) = managed::bind(&host, creator, &root, created);
    let client = host.client(1);

    let request = Request {
        scope: client.scope,
        window: client.window,
        command: Command::Select(Select {
            request: client.window.request_id().expect("request"),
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

// A handoff can preserve an earlier result. Check that the current
// writer never sealed the failed scan as a fresh observation.
fn unsealed(db: &Database, task: TaskId) -> u64 {
    let execution = active_execution(&db.path(), task);
    let count: u64 = db
        .reader()
        .query_row(
            "SELECT count(*) FROM checkpoints WHERE execution_id=?1",
            [execution],
            |row| row.get(0),
        )
        .expect("current seals");
    assert_eq!(count, 0);
    execution
}

#[test]
fn a_missing_torrent_does_not_block_another_writer_or_clean_shutdown() {
    let (db, root, first) = kill_legacy(LEGACY, false);
    let profile = reopen(&db.path(), root.path());
    let client = client(&profile);
    let old = verify_receipt(&db, &client, &first);
    if !crash::temp_exit_proof() {
        eventually(|| {
            client.task_view(old.task).expect("status").status.activity
                == Activity::Blocked(TaskBlocker::ExitProof)
        });
        assert_eq!(active_execution(&db.path(), old.task), first.writer);
        assert_eq!(db.totals().claims, 1);
        return;
    }
    eventually(|| {
        client.task_view(old.task).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::MissingMetainfo)
    });
    assert_eq!(TaskBlocker::MissingMetainfo.action(), TaskAction::AddAgain);
    let blocked = client.task_view(old.task).expect("old").record;
    assert_eq!(blocked.creation, CreationStage::Ready);
    assert_eq!(client.recheck(old.task), Err(ProfileError::Missing));
    assert_eq!(
        client.task_view(old.task).expect("unchanged").record,
        blocked
    );
    assert_ne!(active_execution(&db.path(), old.task), first.writer);
    assert!(blocked.latest_selection.is_some());
    assert!(!matches!(
        blocked.selection,
        Some(SelectionStatus::Confirmed(_))
    ));
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("other torrent");
    let second = client
        .add(host_id(), &torrent(), only(1))
        .expect("independent torrent");
    eventually(|| running(&client.task_view(second.task).expect("independent writer")));
    // Permit only outbound TCP. This torrent has no endpoint, tracker or
    // discovery mechanism. Require a real confirmed activation on the sibling.
    assert!(sources.entries().is_empty());
    let policy = NetworkSettings::new(
        [NetworkCapability::OutboundTcp].into(),
        NetworkLimits::new(Some(8), Some(65_536), Some(8_192)).expect("bounded TCP"),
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
    assert_eq!(
        client.task_view(old.task).expect("retained").record,
        blocked
    );
    assert_eq!(db.totals().claims, 2);
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    supply(&db, root.path(), blocked, &info);
}

// Only an independently assembled host can attach metainfo to old layouts.
// No managed client can supply bytes or alter its grant during the exchange.
fn attach(db: &Database, root: &Path, task: TaskId, info: &Metainfo) -> Result<(), ProfileError> {
    let output = Root::open_downloads(root)
        .expect("root")
        .expect("registered");
    let (store, lock) = ProcessLock::open(&db.path(), None, SystemClock).expect("legacy host");
    let host = Host::from_store(store);
    let scope = host
        .store
        .authorize(PrincipalId::new(1).expect("principal"))
        .expect("grant");
    let task = host.snapshot(scope, task);
    let manifest = host
        .store
        .registration_manifest(host.history, task.execution())
        .expect("manifest")
        .expect("original selection");
    let result = host
        .files(&output)
        .supply_metainfo(scope, task.execution().task, manifest, info);
    host.close();
    lock.cancel_startup().expect("no writer");
    output.close();
    result.map_err(ProfileError::from)
}

fn supply(db: &Database, root: &Path, blocked: Projection, info: &Metainfo) {
    let task = blocked.task;
    let (wrong, _) = Metainfo::extract(&crate::admission::metadata(1)).expect("other layout");
    let before = db.totals();
    assert_eq!(
        attach(db, root, task, &wrong),
        Err(ProfileError::Storage(StoreFailure::StalePlan))
    );
    assert_eq!(db.totals(), before);
    let profile = reopen(&db.path(), root);
    assert_eq!(
        client(&profile).task_view(task).expect("unchanged").record,
        blocked
    );
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(attach(db, root, task, info), Ok(()));
    let profile = reopen(&db.path(), root);
    let client = client(&profile);
    eventually(|| {
        client.task_view(task).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::MetainfoUnconfirmed)
    });
    let scanned = client.task_view(task).expect("empty payload").record;
    assert_eq!(scanned.control_version, blocked.control_version);
    let original = unsealed(db, task);
    assert!(matches!(
        scanned.selection,
        Some(SelectionStatus::Confirmed(_))
    ));
    assert!(scanned.paused);
    // No independent exit proof is available on a same-process reopen.
    // This writer cannot finish its recheck, even with unlimited time.
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(attach(db, root, task, info), Ok(()));
    let profile = reopen(&db.path(), root);
    let client = super::client(&profile);
    eventually(|| {
        client.task_view(task).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::MetainfoUnconfirmed)
    });
    let again = client
        .task_view(task)
        .expect("untrusted replacement")
        .record;
    assert_ne!(unsealed(db, task), original);
    assert_eq!(again.control_version, scanned.control_version);
    assert_eq!(again.selection, scanned.selection);
    assert!(again.paused);
    client
        .remove(task, Some(scanned.control_version))
        .expect("remove without trusting the pieces");
    eventually(|| client.task_view(task).expect("tombstone").record.released);
    assert_eq!(db.totals().claims, 1);
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
}
