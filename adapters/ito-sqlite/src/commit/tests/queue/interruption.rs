//! A queue move can be seen by the next scheduler only after the same
//! commit that makes the complete operand and receipt replayable.

use super::*;
use ito_ports::acceptance::{ConfigureTask, QueueMove, TaskSetting};

fn move_to_front(request: Request, task: &Task) -> (Request, CommitPlan) {
    let edit = ConfigureTask {
        request: RequestId::new(12).expect("request"),
        expected: task.control_version(),
        task: task.execution().task,
        setting: TaskSetting::Queue(QueueMove::Front),
    };
    (
        Request {
            command: Command::ConfigureTask(edit.clone()),
            ..request
        },
        CommitPlan::configure_task(task, edit).expect("move"),
    )
}

fn counts(db: &Connection, edits: i64) -> Result<()> {
    for (table, expected) in [
        ("tasks", 2),
        ("executions", 2),
        ("claims", 2),
        ("outbox", 2),
        ("task_queue", 2),
        ("task_edits", edits),
        ("operations", 2 + edits),
        ("receipts", 2 + edits),
        ("events", 2 + edits),
    ] {
        let count = db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
            r.get::<_, i64>(0)
        })?;
        assert_eq!(count, expected, "{table}");
    }
    let cursor: i64 = db.query_row("SELECT high_water FROM event_cursor", [], |r| r.get(0))?;
    assert_eq!(cursor, 2 + edits);
    Ok(())
}

fn cut(committed: bool, test: &str) -> Result<()> {
    if let Some(target) = std::env::var_os(open::TARGET) {
        let path = std::path::Path::new(&target);
        let (mode, request, create) = reserve_at(path);
        let store = SqliteStore::open(path, mode, FixedClock)?;
        let first = store.commit(request.clone(), create).expect("create").task;
        let second = append(&store, request.clone(), 10);
        let task = store
            .task(request.scope, second)
            .expect("lookup")
            .expect("second");
        let (command, plan) = move_to_front(request, &task);
        store.close()?;
        let mut db = open::writer(path, mode)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let receipt = accept(&tx, &FixedClock, command, &plan)?;
        assert_eq!(receipt.sequence.get(), 3);
        assert_eq!(order(&tx)?, [second, first]);
        tx.cache_flush()?;
        assert!(std::fs::metadata(path.with_extension("db-wal"))?.len() > 32);
        if committed {
            tx.commit()?;
        }
        return open::wait_for_kill();
    }
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("profile.db");
    let module = module_path!().split_once("::").expect("module").1;
    open::interrupt_test(&path, &format!("{module}::{test}"))?;
    for _ in 0..2 {
        let store = SqliteStore::open(&path, None, FixedClock)?;
        let scope = store.authorize(PrincipalId::new(3).expect("owner"))?;
        let receipt = store
            .receipt(scope, RequestId::new(12).expect("move"))
            .expect("lookup");
        let db = open::reader(&path)?;
        let mut ids = order(&db)?;
        assert_eq!(ids.len(), 2);
        if committed {
            ids.reverse();
        }
        assert!(ids[0].get() < ids[1].get());
        assert_eq!(receipt.map(|r| r.task), committed.then_some(ids[1]));
        let task = store
            .task(scope, ids[1])
            .expect("lookup")
            .expect("second task");
        assert_eq!(task.control_version().get(), 1 + u64::from(committed));
        assert_eq!(
            store
                .queue_rank(scope.history(), ids[1])
                .expect("place")
                .place
                .get(),
            if committed { 1 } else { 2 }
        );
        counts(&db, i64::from(committed))?;
        store.close()?;
    }
    Ok(())
}

#[test]
fn killing_before_commit_restores_every_position_and_forgets_the_move() -> Result<()> {
    cut(
        false,
        "killing_before_commit_restores_every_position_and_forgets_the_move",
    )
}

#[test]
fn killing_after_commit_preserves_one_receipt_and_the_reordered_queue() -> Result<()> {
    cut(
        true,
        "killing_after_commit_preserves_one_receipt_and_the_reordered_queue",
    )
}

#[test]
fn a_duplicate_move_never_overtakes_a_subsequent_command() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let a = create.next().clone();
    store.commit(request.clone(), create).expect("first");
    let b = append(&store, request.clone(), 10);
    let (first, old) = move_to_front(
        request.clone(),
        &store
            .task(request.scope, b)
            .expect("lookup")
            .expect("second"),
    );
    let receipt = store.commit(first.clone(), old.clone()).expect("move");
    let (mut later, _) = move_to_front(request, &a);
    let Command::ConfigureTask(ref mut change) = later.command else {
        unreachable!()
    };
    change.request = RequestId::new(13).expect("later");
    let plan = CommitPlan::configure_task(&a, change.clone()).expect("later");
    store.commit(later, plan).expect("restore original order");
    let db = open::reader(&path)?;
    assert_eq!(order(&db)?, [a.execution().task, b]);
    for _ in 0..2 {
        assert_eq!(store.prepare(first.clone()), Ok(Admission::Replay(receipt)));
        assert_eq!(store.commit(first.clone(), old.clone()), Ok(receipt));
    }
    let mut conflict = first;
    let Command::ConfigureTask(ref mut edit) = conflict.command else {
        unreachable!()
    };
    edit.setting = TaskSetting::Queue(QueueMove::Before(a.execution().task));
    assert_eq!(store.prepare(conflict), Err(StoreFailure::RequestConflict));
    assert_eq!(order(&db)?, [a.execution().task, b]);
    counts(&db, 2)?;
    store.close()
}
