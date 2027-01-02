//! Never infer a check from a new control version, or allow a restore,
//! pruning or a stale request to recreate a cancelled check.

use super::*;
use ito_ports::acceptance::Recheck;
use ito_ports::delivery::DeliveryStore;

fn prove_absent(store: &SqliteStore, lost: &Task, first: CreateAttempt) -> Result<Task> {
    use ito_domain::{NonExecution, NonExecutionProof};

    let history = store.history();
    let ticket = store
        .claim_inventory(history, first)
        .expect("claim")
        .expect("inventory");
    let proof = NonExecution {
        attempt: first,
        proof: NonExecutionProof::CompleteInventory,
    };
    let absent = CommitPlan::not_applied(lost, proof).expect("proof");
    store
        .persist(history, absent.clone(), Some(ticket))
        .expect("retire attempt");
    let ready = current(store, lost)?;
    assert_eq!(ready, *absent.next());
    Ok(ready)
}

fn ask(
    store: &SqliteStore,
    request: Request,
    initial: CommitPlan,
) -> Result<(Request, CommitPlan)> {
    let first = Choice::first(store, request.clone(), initial);
    first.submit(store, vec![payload(3, "Album/c")])?;
    let current = first.plan.next();
    let command = Recheck {
        task: current.execution().task,
        request: RequestId::new(7).expect("check"),
        expected: current.control_version(),
    };
    let plan = CommitPlan::recheck(current, command).expect("recheck");
    Ok((
        Request {
            command: Command::Recheck(command),
            ..request
        },
        plan,
    ))
}

#[test]
fn a_forged_end_without_a_result_is_rejected_after_pruning() -> Result<()> {
    let (directory, mode, request, initial) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (request, plan) = ask(&store, request, initial)?;
    store.commit(request.clone(), plan).expect("accept");
    store.close()?;
    let db = Connection::open(&path)?;
    db.execute_batch("DELETE FROM events; UPDATE tasks SET recheck='idle'")?;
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

#[test]
fn refusal_and_cancellation_keep_one_original_receipt_and_no_send() -> Result<()> {
    let (directory, mode, request, initial) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (request, plan) = ask(&store, request, initial)?;
    let db = Connection::open(&path)?;
    for entry in ["recheck_requests", "events"] {
        db.execute_batch(&format!(
            "CREATE TRIGGER stop_check BEFORE INSERT ON {entry}
                      BEGIN SELECT RAISE(IGNORE); END;"
        ))?;
        assert_eq!(
            store.commit(request.clone(), plan.clone()),
            Err(StoreFailure::Corrupt)
        );
        assert_eq!(store.receipt(request.scope, request.command.id()), Ok(None));
        assert!(!db.prepare("SELECT 1 FROM recheck_requests")?.exists([])?);
        db.execute_batch("DROP TRIGGER stop_check")?;
    }
    let receipt = store
        .commit(request.clone(), plan.clone())
        .expect("accepted");
    let command = Pause {
        task: receipt.task,
        request: RequestId::new(8).expect("cancel"),
        expected: receipt.control_version,
    };
    let pause = CommitPlan::pause(plan.next(), command).expect("cancel check");
    let input = Request {
        command: Command::Pause(command),
        ..request
    };
    let cancel = store
        .commit(input.clone(), pause.clone())
        .expect("cancelled");
    assert_eq!(store.commit(request.clone(), plan.clone()), Ok(receipt));
    let mut different = command;
    different.request = receipt.request;
    assert_eq!(
        store
            .prepare(Request {
                command: Command::Pause(different),
                ..input
            })
            .err(),
        Some(StoreFailure::RequestConflict)
    );
    assert!(
        db.prepare("SELECT 1 FROM recheck_requests WHERE finished_seq=?1")?
            .exists([cancel.sequence.get()])?
    );
    assert!(!db.prepare("SELECT 1 FROM attempts")?.exists([])?);
    assert_eq!(
        crate::projection::task(&db, cancel.task)?.as_ref(),
        Some(pause.next())
    );
    store.close()?;
    db.execute_batch("DELETE FROM events")?;
    drop(db);
    let store = SqliteStore::open(
        &path,
        crate::OpenMode::Existing {
            profile: request.scope.profile,
            epoch: request.scope.epoch,
        },
        FixedClock,
    )?;
    assert_eq!(store.commit(request, plan), Ok(receipt));
    assert_eq!(store.commit(input, pause), Ok(cancel));
    store.close()
}

#[test]
fn a_paused_check_can_retry_after_a_lost_grant_and_proven_non_execution() -> Result<()> {
    use ito_domain::Desired;
    use ito_ports::store::Claim;

    let (directory, mode, request, initial) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (request, plan) = ask(&store, request, initial)?;
    let receipt = store.commit(request.clone(), plan.clone()).expect("accept");
    let first = attempt(plan.next());
    let sent = CommitPlan::dispatch(plan.next(), first).expect("first grant");
    issue(&store, sent.clone())?;
    store.close()?;

    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let lost = current(&store, sent.next())?;
    assert_eq!(lost, sent.next().mark_uncertain(first).expect("unknown"));
    let history = store.history();
    let ready = prove_absent(&store, &lost, first)?;
    store.close()?;
    let db = Connection::open(&path)?;
    db.execute_batch("DELETE FROM events")?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(store.commit(request, plan), Ok(receipt));
    let snapshot = store
        .delivery_snapshot(history, receipt.task)
        .expect("read")
        .expect("task");
    assert_eq!(snapshot.task, ready);
    assert_eq!(snapshot.claim, Claim::held_by(&snapshot.task));
    assert_eq!(snapshot.next, Attempt::new(2));
    let second = CreateAttempt {
        number: snapshot.next.expect("fresh number"),
        ..first
    };
    let retry = CommitPlan::dispatch(&snapshot.task, second).expect("retry paused check");
    issue(&store, retry.clone())?;
    assert!(matches!(
        issue(&store, retry.clone()),
        Err(StoreError::StalePlan)
    ));
    let binding = Binding {
        attempt: second,
        id: BindingId::new(9).expect("writer"),
    };
    let bound = CommitPlan::bind(retry.next(), binding).expect("first writer");
    store.commit_transition(history, bound.clone())?;
    assert_eq!(bound.next().desired(), Desired::Paused);
    assert_eq!(bound.next().control_version(), receipt.control_version);
    assert!(bound.next().recheck_requested());
    assert!(bound.next().needs_full_recheck());
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(current(&store, &lost)?, *bound.next());
    assert_eq!(db.query_row(
        "SELECT count(*) FROM attempts WHERE check_intent='paused' AND dispatch_control_version=?1",
        [receipt.control_version.get()], |row| row.get::<_, u64>(0))?, 2);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM events WHERE recheck_requested=1 AND desired='paused'",
            [],
            |row| row.get::<_, u64>(0)
        )?,
        2
    );
    store.close()
}

fn cancel_after_proof(store: &SqliteStore, request: Request, initial: CommitPlan) -> Result<Task> {
    let (request, check) = ask(store, request, initial)?;
    let receipt = store
        .commit(request.clone(), check.clone())
        .expect("recheck");
    let first = attempt(check.next());
    let grant = CommitPlan::dispatch(check.next(), first).expect("grant");
    issue(store, grant.clone())?;
    let lost = CommitPlan::uncertain(grant.next(), first).expect("lost");
    store.commit_transition(store.history(), lost.clone())?;
    let ready = prove_absent(store, lost.next(), first)?;
    let command = Pause {
        task: receipt.task,
        request: RequestId::new(8).expect("pause"),
        expected: receipt.control_version,
    };
    let cancel = CommitPlan::pause(&ready, command).expect("cancel");
    store
        .commit(
            Request {
                command: Command::Pause(command),
                ..request
            },
            cancel.clone(),
        )
        .expect("pause");
    assert_eq!(current(store, &ready)?, *cancel.next());
    assert!(!cancel.next().recheck_requested());
    Ok(cancel.next().clone())
}

#[test]
fn resuming_after_proven_non_execution_does_not_drop_the_scan_barrier() -> Result<()> {
    let (directory, mode, request, initial) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let paused = cancel_after_proof(&store, request.clone(), initial)?;
    let command = ito_ports::acceptance::Resume {
        task: paused.execution().task,
        request: RequestId::new(9).expect("resume"),
        expected: paused.control_version(),
    };
    let resume = CommitPlan::resume(&paused, command).expect("resume");
    store
        .commit(
            Request {
                command: Command::Resume(command),
                ..request
            },
            resume.clone(),
        )
        .expect("run");
    let second = CreateAttempt {
        execution: paused.execution(),
        number: Attempt::new(2).expect("second grant"),
    };
    let retry = CommitPlan::dispatch(resume.next(), second).expect("send");
    assert!(retry.next().needs_full_recheck());
    assert!(!retry.next().recheck_requested());
    issue(&store, retry.clone())?;
    store.close()?;
    let db = Connection::open(&path)?;
    db.execute_batch("DELETE FROM events")?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let lost = current(&store, &paused)?;
    assert!(
        lost.needs_full_recheck(),
        "lost the first grant's scan barrier"
    );
    assert_eq!(lost, retry.next().mark_uncertain(second).expect("lost"));
    store.close()
}

fn fresh_request(store: &SqliteStore, request: Request, initial: CommitPlan) -> Result<Task> {
    let paused = cancel_after_proof(store, request.clone(), initial)?;
    let command = Recheck {
        task: paused.execution().task,
        request: RequestId::new(9).expect("fresh request"),
        expected: paused.control_version(),
    };
    let check = CommitPlan::recheck(&paused, command).expect("fresh check");
    store
        .commit(
            Request {
                command: Command::Recheck(command),
                ..request
            },
            check.clone(),
        )
        .expect("accept");
    Ok(check.next().clone())
}

#[test]
fn after_proven_non_execution_a_cancelled_check_can_be_requested_again() -> Result<()> {
    let (directory, mode, request, initial) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let check = fresh_request(&store, request, initial)?;
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(current(&store, &check)?, check);
    let retry = CommitPlan::dispatch(
        &check,
        CreateAttempt {
            execution: check.execution(),
            number: Attempt::new(2).expect("second grant"),
        },
    )
    .expect("fresh grant");
    issue(&store, retry.clone())?;
    assert_eq!(current(&store, &check)?, *retry.next());
    store.close()
}

#[test]
fn a_late_writer_or_restore_freezes_a_new_request_after_proven_non_execution() -> Result<()> {
    let (directory, mode, request, initial) = example();
    let path = directory.path().join("profile.db");
    let backup = directory.path().join("backup.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let check = fresh_request(&store, request, initial)?;
    store.backup(&backup)?;
    let next = CreateAttempt {
        execution: check.execution(),
        number: Attempt::new(2).expect("second grant"),
    };
    let retry = CommitPlan::dispatch(&check, next).expect("eligible");
    let late = ito_domain::CreateOutcome::Bound(BindingId::new(9).expect("writer"));
    let conflict = CommitPlan::compare_create_outcome(&check, attempt(&check), late)
        .expect("first attempt")
        .expect("contradiction");
    store.commit_transition(store.history(), conflict.clone())?;
    assert!(matches!(
        issue(&store, retry.clone()),
        Err(StoreError::StalePlan)
    ));
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let frozen = current(&store, &check)?;
    assert_eq!(frozen, *conflict.next());
    assert!(frozen.recheck_requested());
    assert!(frozen.is_frozen());
    assert!(!frozen.is_dispatchable());
    assert_eq!(
        CommitPlan::compare_create_outcome(&frozen, attempt(&check), late),
        Ok(None)
    );
    store.close()?;
    let restored = SqliteStore::restore(&path, &backup, None, FixedClock)?;
    let held = current(&restored, &check)?;
    assert_eq!(held, check.freeze_after_restore().expect("held"));
    assert!(held.recheck_requested());
    assert!(!held.is_dispatchable());
    assert!(matches!(
        issue(&restored, retry),
        Err(StoreError::StalePlan)
    ));
    restored.close()
}

#[test]
fn a_binding_event_cannot_complete_the_last_check_after_pruning() -> Result<()> {
    let (directory, mode, request, initial) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (request, plan) = ask(&store, request, initial)?;
    store.commit(request.clone(), plan.clone()).expect("accept");
    let grant = CommitPlan::dispatch(plan.next(), attempt(plan.next())).expect("dispatch");
    issue(&store, grant.clone())?;
    let held = bind(&store, grant.next())?;
    assert_eq!(held.recheck(), ito_domain::Recheck::Scanning);
    assert_eq!(held.checkpoint_serial(), None);
    store.close()?;
    let db = Connection::open(&path)?;
    db.execute_batch("DELETE FROM events; UPDATE tasks SET recheck='idle'")?;
    let forged = "UPDATE recheck_requests SET finished_seq=(SELECT high_water FROM event_cursor)";
    assert!(db.execute_batch(forged).is_err());
    // Simulate corruption with the original schema still in place.
    let trigger: String = db.query_row(
        "SELECT sql FROM sqlite_schema WHERE name='protect_recheck'",
        [],
        |r| r.get(0),
    )?;
    db.execute_batch("DROP TRIGGER protect_recheck")?;
    db.execute_batch(forged)?;
    db.execute_batch(&trigger)?;
    assert!(matches!(
        crate::projection::task(&db, held.execution().task),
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
