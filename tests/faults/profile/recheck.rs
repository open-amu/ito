//! A killed voluntary check must use its own receipt and the last
//! committed physical identity, even with a stranger at the old name.

use super::*;
use ito_domain::Completion;
use ito_ports::files::{FileStore, PayloadRoot};
use ito_profile::{Filter, ListUpdate};
use rusqlite::Connection;
use std::fs;

const TEST: &str = "profile::faults::recheck::a_kill_at_each_recheck_step_keeps_the_paused_choice_and_replaces_once";
const CLOSE: Duration = Duration::from_secs(20);
const RESULT: &str = "SELECT EXISTS(
    SELECT 1 FROM recheck_requests r JOIN events e ON e.seq=r.finished_seq AND e.task_id=r.task_id
    WHERE r.control_version=2 AND e.control_version=2 AND e.kind='checkpoint'
      AND e.recheck_requested=0 AND e.desired='paused' AND e.completion='incomplete'
      AND e.verified_bytes=0 AND e.wanted_bytes=16391)";

fn add(app: &ProfileClient) -> AddReceipt {
    app.add(
        HostTaskId::from_bytes([0x52; 16]),
        &torrent(),
        only(2).paused(),
    )
    .expect("paused")
}

fn hold(database: &Path, root: &Path) -> ! {
    let cut = env::var(CASE).expect("cut");
    let profile = reopen(database, root);
    let app = client(&profile);
    let task = add(&app).task;
    let updates = app.subscribe(Filter::Task(task)).expect("updates");
    let Some(ListUpdate::Full(rows)) = updates.next(Duration::ZERO).expect("initial") else {
        panic!("expected one list");
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].record.revision.get(), 1);
    let db = Connection::open(database).expect("independent witness");
    if cut == "1" {
        // The previous transaction can commit but no attempt may escape.
        db.execute_batch(
            "CREATE TRIGGER stop_dispatch BEFORE INSERT ON attempts
            BEGIN SELECT RAISE(ABORT,'before dispatch'); END;",
        )
        .expect("dispatch gate");
    }
    let check = app.recheck(task).expect("request");
    assert_eq!(check.get(), 2);
    let observed = |sql| {
        db.query_row(sql, [], |row| row.get::<_, bool>(0))
            .expect("visible commit")
    };
    match cut.as_str() {
        "0" => assert_eq!(app.recheck(task), Ok(check)),
        "1" => eventually(|| {
            observed("SELECT EXISTS(SELECT 1 FROM events WHERE kind='replace_missing')")
        }),
        "2" => eventually(|| observed(RESULT)),
        _ => unreachable!(),
    }
    // No list update has been delivered. The first post-crash delivery
    // must include the result even if the previous picker already sealed.
    owner::publish(
        committed(database, task, check),
        active_execution(database, task),
    )
}

// The group lock outlives this root registration. Another process can
// commit the request but cannot build any physical candidate.
fn block_drain(db: &Database, root: &Path, task: TaskId) -> ito_fs::PayloadGuard {
    let (store, lock) =
        ProcessLock::open(&db.path(), None, ito_runtime::SystemClock).expect("open");
    let manifest = store
        .manifest(store.history(), task)
        .expect("current group");
    let root = ito_fs::Root::open_downloads(root)
        .expect("root")
        .expect("registered");
    let guard = root.guard_payloads(&manifest).expect("shared guard");
    root.close();
    store.close().expect("close");
    lock.cancel_startup().expect("handoff");
    guard
}

#[derive(Eq, PartialEq, Debug)]
struct Object {
    file: [u8; 16],
    parent: [u8; 16],
    stamp: [u8; 16],
    inode: [u8; 16],
    path: String,
}

fn saved(db: &Database, task: TaskId) -> Object {
    db.reader()
        .query_row(
            "SELECT s.file_token,s.parent_token,s.object_token,s.inode,s.path
        FROM saved_files s JOIN claims c USING(task_id)
        JOIN payload_claims p ON p.execution_id=c.execution_id AND p.file_token=s.file_token
        WHERE s.task_id=?1 AND s.file_id=2 AND (SELECT count(*) FROM saved_files)=1
          AND (SELECT count(*) FROM payload_claims)=1",
            [task.get()],
            |row| {
                Ok(Object {
                    file: row.get(0)?,
                    parent: row.get(1)?,
                    stamp: row.get(2)?,
                    inode: row.get(3)?,
                    path: row.get(4)?,
                })
            },
        )
        .expect("exactly one active file claim")
}

fn check_files(root: &Path, replaced: bool) {
    assert_eq!(fs::read(root.join("away")).expect("moved"), b"original");
    assert_eq!(fs::read(root.join("test/b")).expect("stranger"), b"foreign");
    let dir = root.join("test");
    assert_eq!(
        fs::read_dir(&dir).expect("folder").count(),
        1 + usize::from(replaced)
    );
    if replaced {
        assert!(fs::read(dir.join("b(1)")).expect("replacement").is_empty());
    }
}

fn ledger(db: &Database, replaced: bool, finished: bool) {
    let totals = db.totals();
    assert_eq!(totals.effects, totals.executions);
    assert_eq!(
        (
            totals.tasks,
            totals.claims,
            totals.operations,
            totals.receipts
        ),
        (1, 1, 2, 2)
    );
    let db = db.reader();
    let count = |sql| {
        db.query_row(sql, [], |row| row.get::<_, u64>(0))
            .expect("count")
    };
    assert_eq!(count("SELECT count(*) FROM recheck_requests"), 1);
    assert_eq!(
        count(
            "SELECT count(*) FROM events WHERE kind='replace_missing' AND revision=3
        AND recheck_requested=1 AND control_version=2 AND desired='paused'"
        ),
        u64::from(replaced)
    );
    assert_eq!(
        count("SELECT count(*) FROM events WHERE kind='replace_missing'"),
        u64::from(replaced)
    );
    assert_eq!(
        count("SELECT count(*) FROM attempts WHERE check_intent='paused'"),
        u64::from(finished)
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM attempts a JOIN recheck_requests r USING(execution_id)
             JOIN outbox o USING(execution_id,effect_id)
             WHERE a.dispatch_revision=4 AND a.dispatch_control_version=r.control_version
               AND a.ordinal=1 AND a.generation=1 AND o.kind='create'
               AND o.last_attempt=a.attempt AND o.state='confirmed' AND o.result='applied'"
        ),
        u64::from(finished)
    );
    assert_eq!(
        count("SELECT count(*) FROM attempts WHERE check_intent IS NOT 'paused'"),
        0
    );
    assert_eq!(count(RESULT), u64::from(finished));
    if !finished {
        assert_eq!(
            (totals.executions, totals.events),
            (1, 2 + u64::from(replaced))
        );
        assert_eq!(
            count("SELECT revision FROM tasks WHERE recheck='queued' AND completion IS NULL"),
            2 + u64::from(replaced)
        );
    }
}

#[test]
fn a_kill_at_each_recheck_step_keeps_the_paused_choice_and_replaces_once() {
    if let Some(database) = env::var_os(DATABASE) {
        let root = env::var_os(ROOT).expect("root");
        hold(Path::new(&database), Path::new(&root));
    }
    let cuts = if crash::temp_exit_proof() { 3 } else { 2 };
    for cut in 0..cuts {
        let db = Database::temporary();
        let root = ManagedDir::new().expect("private root");
        let path = root.path();
        let profile = ManagedProfile::create(ProfileOptions::new(db.path(), path)).expect("create");
        let row = add(&client(&profile));
        let task = row.task;
        assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
        let original = saved(&db, task);
        assert_eq!(original.file, original.stamp);
        assert_eq!(original.path, "test/b");
        fs::write(path.join("test/b"), b"original").expect("bytes");
        fs::rename(path.join("test/b"), path.join("away")).expect("move");
        fs::write(path.join("test/b"), b"foreign").expect("occupied");
        let guard = (cut == 0).then(|| block_drain(&db, path, task));
        let barrier = owner::kill(&db.path(), path, TEST, cut);
        assert_eq!(
            (barrier.task, barrier.control, barrier.sequence),
            (task, 2, 2)
        );
        assert_eq!(barrier.writer, active_execution(&db.path(), task));
        drop(guard);
        if cut == 1 {
            Connection::open(db.path())
                .expect("open")
                .execute_batch("DROP TRIGGER stop_dispatch")
                .expect("remove gate");
        }
        ledger(&db, cut != 0, cut == 2);
        check_files(path, cut != 0);
        let mut admitted = (cut != 0).then(|| saved(&db, task));
        if cut == 0 {
            assert_eq!(saved(&db, task), original);
        }
        for _ in 0..2 {
            let profile = reopen(&db.path(), path);
            let app = client(&profile);
            let request = verify_receipt(&db, &app, &barrier);
            assert_eq!(request.revision.get(), 2);
            assert_eq!(add(&app), row);
            eventually(|| !app.task_view(task).expect("task").record.recheck_requested);
            let checked = subscription::single(&app, task).record;
            assert_eq!(checked.control_version, request.control_version);
            assert_eq!(checked.desired, Desired::Paused);
            assert_eq!(checked.completion(), Some(Completion::Incomplete));
            assert_eq!(checked.progress.expect("sealed").verified_bytes(), 0);
            let files = app.files(task).expect("listing");
            assert_eq!(files.iter().filter(|file| file.selected).count(), 1);
            assert!(files[1].selected && !files[1].missing);
            assert_eq!(files[1].verified_bytes, Some(0));
            assert_eq!(
                files[1].saved_path.as_deref(),
                Some(path.join("test/b(1)").as_path())
            );
            let current = saved(&db, task);
            assert_eq!(
                (current.file, current.parent),
                (original.file, original.parent)
            );
            assert_ne!(current.stamp, original.stamp);
            assert_ne!(current.inode, original.inode);
            assert_eq!(current.path, "test/b(1)");
            assert_eq!(admitted.get_or_insert_with(|| saved(&db, task)), &current);
            assert_eq!(profile.shutdown(CLOSE), Ok(ShutdownState::Clean));
            ledger(&db, true, true);
            check_files(path, true);
            assert_eq!(saved(&db, task), current);
        }
    }
}
