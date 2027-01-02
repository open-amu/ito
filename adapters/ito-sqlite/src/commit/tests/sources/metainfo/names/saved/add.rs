//! Admission supplies the first choice, but never a priority confirmation.
//! Pruning, later choices and release must preserve exactly that origin.

use super::*;
use ito_domain::{Desired, SelectionStatus, Start};
use ito_ports::{
    acceptance::{HostTaskId, Resume},
    files::{AddStore, InitialSelection},
    watch::{Filter, Projection, WatchStore},
};

mod deletion;
mod export;
mod live;
mod many;
mod sharing;
mod windows;

fn initial(start: Start) -> InitialSelection {
    let input = SelectionInput::before_dispatch(
        &Layout(1),
        ManifestId::new(18).expect("layout"),
        &[file(1)],
    )
    .expect("native choice");
    InitialSelection {
        sharing: Default::default(),
        host_task_id: HostTaskId::from_bytes([6; 16]),
        start,
        all_files: false,
        input,
        metainfo: named("Album"),
    }
}

fn add(
    store: &SqliteStore,
    request: Request,
    plan: CommitPlan,
    start: Start,
) -> Result<(Receipt, Task)> {
    add_with(store, request, plan, initial(start))
}

fn add_with(
    store: &SqliteStore,
    request: Request,
    plan: CommitPlan,
    initial: InitialSelection,
) -> Result<(Receipt, Task)> {
    let plan = plan.with_initial(initial).expect("initial selection");
    let task = plan.next().clone();
    let copied = request.clone();
    let receipt = store.writer.transact(move |db| {
        let group = ManagedFiles {
            manifest: &manifest(),
            sources: None,
            metainfo: Some(&crate::sources::metainfo::Record::new(named("Album"))),
            payloads: Some(&[payload(1, "Album/a")]),
        };
        accept_with_files(db, &FixedClock, copied, &plan, Some(group))
    })?;
    assert_eq!(
        store.task(request.scope, receipt.task).expect("current"),
        Some(task.clone())
    );
    assert_eq!(task.revision().get(), 1);
    assert_eq!(task.control_version().get(), 1);
    let expected = Projection::from_task(&task, receipt.sequence);
    let snapshot = store
        .snapshot(request.scope, Filter::All)
        .expect("first list");
    assert_eq!(snapshot.high_water, 1);
    assert_eq!(snapshot.rows, std::slice::from_ref(&expected));
    assert_eq!(
        store.current(request.scope, receipt.task),
        Ok(Some((task.clone(), expected)))
    );
    Ok((receipt, task))
}

fn original(store: &SqliteStore, request: Request, start: Start, receipt: Receipt) {
    let (found, owner) = store
        .added(request.scope, root(), &[target()], &initial(start), false)
        .expect("authorized lookup")
        .expect("retained");
    assert_eq!(found, receipt);
    assert_eq!(owner.task, receipt.task);
}

fn dispatch(store: &SqliteStore, ready: &Task) -> Result<CommitPlan> {
    let grant = CommitPlan::dispatch(ready, attempt(ready)).expect("eligible");
    issue(store, grant.clone())?;
    Ok(grant)
}

#[test]
fn an_initial_pause_permits_many_replacements_but_only_the_last_reaches_the_writer() -> Result<()> {
    let (dir, mode, request, plan) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (receipt, mut task) = add(&store, request.clone(), plan, Start::Paused)?;
    let db = Connection::open(&path)?;
    assert_acceptance(&db, 1);
    assert!(
        db.prepare(
            "SELECT 1 FROM events WHERE kind='create' AND desired='paused'
        AND selection_version=1 AND selection_status='pending' AND control_version=1"
        )?
        .exists([])?
    );
    let mut events = vec![Projection::from_task(&task, receipt.sequence)];
    for serial in 5..=11 {
        let (slot, path) = if serial % 2 == 1 {
            (3, "Album/c")
        } else {
            (1, "Album/a")
        };
        let next = Choice::choose(request.clone(), &task, serial, &[file(slot)]);
        let accepted = next.submit(&store, vec![payload(slot, path)])?;
        task = next.plan.next().clone();
        events.push(Projection::from_task(&task, accepted.sequence));
        assert_eq!(task.desired(), Desired::Paused);
        assert_eq!(task.control_version().get(), serial - 3);
        assert_eq!(
            store.task(request.scope, receipt.task).expect("current"),
            Some(task.clone())
        );
    }
    for (table, count) in [
        ("operations", 8),
        ("receipts", 8),
        ("selections", 8),
        ("payload_claims", 2),
        ("saved_files", 2),
        ("control_actions", 0),
        ("attempts", 0),
        ("events", 8),
    ] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, usize>(0))?,
            count
        );
    }
    let records = store
        .scan(
            request.scope,
            Filter::All,
            0,
            std::num::NonZeroU16::new(8).expect("all revisions"),
        )
        .expect("changes");
    assert_eq!(records.scanned, 8);
    assert_eq!(records.changes, events);
    assert_eq!(db.execute("DELETE FROM events", [])?, 8);
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        store.task(request.scope, receipt.task).expect("current"),
        Some(task.clone())
    );
    let snapshot = store
        .snapshot(request.scope, Filter::All)
        .expect("pruned list");
    assert_eq!(snapshot.high_water, 8);
    assert_eq!(snapshot.rows, &events[7..]);
    original(&store, request.clone(), Start::Paused, receipt);
    let command = Resume {
        request: RequestId::new(12).expect("resume"),
        task: receipt.task,
        expected: task.control_version(),
    };
    let resume = CommitPlan::resume(&task, command).expect("resume");
    store
        .commit(
            Request {
                command: Command::Resume(command),
                ..request
            },
            resume.clone(),
        )
        .expect("resume");
    let grant = dispatch(&store, resume.next())?;
    let attempt = attempt(&task);
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let lost = grant.next().mark_uncertain(attempt).expect("lost create");
    assert_eq!(
        store.task(request.scope, receipt.task).expect("current"),
        Some(lost.clone())
    );
    let binding = Binding {
        attempt,
        id: BindingId::new(9).expect("writer"),
    };
    let bound = CommitPlan::bind(&lost, binding).expect("late reply");
    store.commit_transition(store.history(), bound.clone())?;
    assert!(matches!(
        store.commit_transition(store.history(), bound.clone()),
        Err(StoreError::StalePlan)
    ));
    assert_eq!(
        store.task(request.scope, receipt.task).expect("current"),
        Some(bound.next().clone())
    );
    let key = task.latest_selection().expect("latest choice");
    assert_eq!(key.selection_version.get(), 8);
    assert_eq!(
        bound.next().selection(),
        Some(SelectionStatus::Pending(key))
    );
    original(&store, request.clone(), Start::Paused, receipt);
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        store.task(request.scope, receipt.task).expect("current"),
        Some(bound.next().clone())
    );
    store.close()?;
    // The dispatch version includes every replacement. Neither a higher
    // number nor a later binding can stand in for an explicit resume.
    assert_eq!(db.execute("DELETE FROM events", [])?, 4);
    assert_eq!(
        db.execute("UPDATE operations SET kind='pause' WHERE kind='resume'", [])?,
        1
    );
    assert!(
        matches!(
            SqliteStore::open(&path, mode, FixedClock),
            Err(StoreError::Corrupt)
        ),
        "a paused add dispatched without a resume"
    );
    Ok(())
}

#[test]
fn releasing_a_never_dispatched_add_retains_the_first_receipt_after_pruning() -> Result<()> {
    for start in [Start::Run, Start::Paused] {
        let (dir, mode, request, plan) = example();
        let path = dir.path().join("profile.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        let (receipt, task) = add(&store, request.clone(), plan, start)?;
        let command = Remove {
            request: RequestId::new(6).expect("remove"),
            task: receipt.task,
            expected: task.control_version(),
        };
        let remove = CommitPlan::remove(&task, command).expect("remove");
        let release = CommitPlan::release(remove.next()).expect("free");
        let expected = release.next().clone();
        store
            .commit(
                Request {
                    command: Command::Remove(command),
                    ..request
                },
                remove,
            )
            .expect("remove");
        assert!(store.writer.transact(move |db| release_with_files(
            db,
            &release,
            Some(&manifest())
        ))?);
        store.close()?;
        let db = Connection::open(&path)?;
        assert_eq!(db.execute("DELETE FROM events", [])?, 3);
        for table in [
            "saved_files",
            "task_file_names",
            "payload_claims",
            "claims",
            "attempts",
        ] {
            assert!(!db.prepare(&format!("SELECT 1 FROM {table}"))?.exists([])?);
        }
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        assert_eq!(
            store.task(request.scope, receipt.task).expect("current"),
            Some(expected)
        );
        original(&store, request, start, receipt);
        store.close()?;
    }
    Ok(())
}

#[test]
fn retiring_the_first_writer_can_inherit_selection_one_at_control_version_one() -> Result<()> {
    let (dir, mode, request, plan) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (receipt, task) = add(&store, request.clone(), plan, Start::Run)?;
    let bound = bind(&store, dispatch(&store, &task)?.next())?;
    assert_eq!(bound.selection(), task.selection());
    let ready = retire_writer(&store, &bound)?;
    assert!(ready.inherited_selection());
    assert_eq!(ready.control_version(), receipt.control_version);
    assert_eq!(ready.selection(), task.selection());
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(current(&store, &task)?, ready);
    let next = bind(&store, dispatch(&store, &ready)?.next())?;
    assert_eq!(next.selection(), task.selection());
    assert_eq!(next.control_version(), receipt.control_version);
    assert_eq!(next.execution().generation.get(), 2);
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(current(&store, &task)?, next);
    original(&store, request, Start::Run, receipt);
    store.close()
}

#[test]
fn restore_holds_the_initial_choice_and_replays_only_after_reauthorization() -> Result<()> {
    for start in [Start::Run, Start::Paused] {
        let (dir, mode, request, plan) = example();
        let path = dir.path().join("profile.db");
        let copy = dir.path().join("snapshot.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        let (receipt, task) = add(&store, request.clone(), plan, start)?;
        store.backup(&copy)?;
        store.close()?;
        let restored = SqliteStore::restore(&path, &copy, None, FixedClock)?;
        assert_ne!(restored.history().epoch, receipt.epoch);
        assert_eq!(
            restored.owner_scope(restored.history(), receipt.task)?,
            None
        );
        assert_eq!(
            restored.added(request.scope, root(), &[target()], &initial(start), false),
            Err(StoreFailure::WrongEpoch)
        );
        let fresh = Request {
            scope: restored.authorize(request.scope.principal)?,
            ..request
        };
        original(&restored, fresh.clone(), start, receipt);
        let held = task.freeze_after_restore().expect("hold");
        assert_eq!(current(&restored, &task)?, held);
        restored.close()?;
        let store = SqliteStore::open(&path, None, FixedClock)?;
        original(&store, fresh, start, receipt);
        assert_eq!(current(&store, &task)?, held);
        store.close()?;
    }
    Ok(())
}

#[test]
fn a_damaged_key_start_or_first_receipt_cannot_be_reused_after_pruning() -> Result<()> {
    for (guard, sql) in [
        (
            "protect_host_task",
            "UPDATE host_tasks SET host_task_id=zeroblob(16)",
        ),
        ("protect_host_task", "UPDATE host_tasks SET paused=1"),
        ("protect_host_task", "UPDATE host_tasks SET all_files=1"),
        (
            "protect_host_task",
            "PRAGMA ignore_check_constraints=ON; UPDATE host_tasks SET digest=zeroblob(31)",
        ),
        ("retain_host_task", "DELETE FROM host_tasks"),
        ("", "UPDATE receipts SET request_id=request_id+1"),
        ("", "UPDATE receipts SET profile_id=profile_id+1"),
    ] {
        let (dir, mode, request, plan) = example();
        let path = dir.path().join("profile.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        add(&store, request, plan, Start::Run)?;
        store.close()?;
        let db = Connection::open(&path)?;
        for protected in [
            "DELETE FROM host_tasks",
            "UPDATE host_tasks SET paused=1",
            "INSERT OR REPLACE INTO host_tasks SELECT * FROM host_tasks",
        ] {
            assert!(db.execute(protected, []).is_err(), "{protected}");
        }
        assert_eq!(db.execute("DELETE FROM events", [])?, 1);
        if guard.is_empty() {
            assert_eq!(db.execute(sql, [])?, 1);
        } else {
            damage(&db, guard, sql)?;
        }
        assert!(
            matches!(
                SqliteStore::open(&path, mode, FixedClock),
                Err(StoreError::Corrupt)
            ),
            "{sql}"
        );
    }
    Ok(())
}

#[test]
fn an_old_paused_dispatch_cannot_count_for_a_later_check_after_pruning() -> Result<()> {
    use ito_ports::acceptance::Recheck;
    let (dir, mode, request, plan) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (receipt, original) = add(&store, request.clone(), plan, Start::Paused)?;
    let ask = |task: &Task, serial| {
        let command = Recheck {
            task: receipt.task,
            request: RequestId::new(serial).expect("id"),
            expected: task.control_version(),
        };
        let plan = CommitPlan::recheck(task, command).expect("recheck");
        store
            .commit(
                Request {
                    command: Command::Recheck(command),
                    ..request
                },
                plan.clone(),
            )
            .expect("accepted");
        plan
    };
    let first = ask(&original, 7);
    let bound = bind(&store, dispatch(&store, first.next())?.next())?;
    let pause = Pause {
        task: receipt.task,
        request: RequestId::new(8).expect("id"),
        expected: bound.control_version(),
    };
    let cancel = CommitPlan::pause(&bound, pause).expect("cancel check");
    store
        .commit(
            Request {
                command: Command::Pause(pause),
                ..request
            },
            cancel.clone(),
        )
        .expect("cancel");
    let next = ask(cancel.next(), 9);
    assert_eq!(next.next().recheck(), ito_domain::Recheck::Retiring);
    assert_eq!(current(&store, next.next())?, *next.next());
    store.close()?;
    let db = Connection::open(&path)?;
    db.execute_batch("DELETE FROM events; UPDATE tasks SET recheck='scanning'")?;
    assert!(matches!(
        crate::projection::task(&db, receipt.task),
        Err(StoreError::Corrupt)
    ));
    drop(db);
    assert!(matches!(
        SqliteStore::open(
            &path,
            crate::OpenMode::Existing {
                profile: request.scope.profile,
                epoch: request.scope.epoch
            },
            FixedClock
        ),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}
