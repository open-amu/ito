//! Only a named, never sent proposal lost to a pin failure can be
//! inherited again. The old version stays rejected across the handoff.

use super::*;
use ito_domain::{
    Attempt, Binding, BindingId, CreateAttempt, Generation, RetirementCompletion, SelectionStatus,
};
use ito_ports::{
    acceptance::Resume, checkpoint::CheckpointStore, delivery::DeliveryStore,
    store::SelectionRejection,
};

fn attempt(task: &Task) -> CreateAttempt {
    CreateAttempt {
        execution: task.execution(),
        number: Attempt::new(1).expect("first"),
    }
}

fn issue(store: &SqliteStore, plan: CommitPlan) -> Result<()> {
    store
        .writer
        .transact(move |db| dispatch_files(db, &plan, &manifest(), Some(ORIGINAL)))
}

fn bind(store: &SqliteStore, dispatched: &Task) -> Result<Task> {
    let binding = Binding {
        id: BindingId::new(dispatched.execution().id.get()).expect("binding"),
        attempt: attempt(dispatched),
    };
    let bound = CommitPlan::bind(dispatched, binding).expect("bind");
    store.commit_transition(store.history(), bound.clone())?;
    let task = bound.next().clone();
    store
        .writer
        .transact(move |db| control_reply(db, &task, binding, true))?;
    current(store, bound.next())
}

fn current(store: &SqliteStore, prior: &Task) -> Result<Task> {
    let task = prior.execution().task;
    store.read(|db| crate::projection::task(db, task)?.ok_or(StoreError::Corrupt))
}

fn pending(store: &SqliteStore, request: Request, plan: CommitPlan) -> Result<Task> {
    let first = Choice::first(store, request, plan);
    first.submit(store, vec![payload(3, "Album (1)/c")])?;
    let task = first.plan.next();
    let command = Resume {
        request: RequestId::new(7).expect("resume"),
        task: task.execution().task,
        expected: task.control_version(),
    };
    let resume = CommitPlan::resume(task, command).expect("run");
    store
        .commit(
            Request {
                command: Command::Resume(command),
                ..request
            },
            resume.clone(),
        )
        .expect("resume");
    let plan = CommitPlan::dispatch(resume.next(), attempt(resume.next())).expect("first");
    issue(store, plan.clone())?;
    bind(store, plan.next())
}

fn retire_writer(store: &SqliteStore, bound: &Task) -> Result<Task> {
    let mut next = bound.execution();
    next.id = store.next_execution(store.history()).expect("next");
    next.generation = Generation::new(next.generation.get() + 1).expect("generation");
    next.session.epoch = InstanceEpoch::new(next.session.epoch.get() + 1).expect("session");
    let retirement =
        CommitPlan::retire(bound, next, RetirementCompletion::Discard).expect("retire");
    store.writer.transact(move |db| retire(db, &retirement))?;
    current(store, bound)
}

fn check(store: &SqliteStore, task: &Task, expected: Option<ManifestId>) {
    let history = store.history();
    let snapshot = store
        .delivery_snapshot(history, task.execution().task)
        .expect("read")
        .expect("present");
    assert_eq!(snapshot.task, *task);
    assert_eq!(snapshot.displaced, expected);
    let group = store.displaced_files(history, task);
    if expected.is_some() {
        assert!(group.expect("probe") == (manifest(), vec![payload(3, "Album (1)/c")]));
        let rows = store
            .read(|db| crate::checkpoint::file_progress(db, history, task))
            .expect("unavailable file without a seal");
        assert_eq!(
            &*rows,
            &[ito_domain::FileProgress {
                file_id: file(3),
                verified_bytes: None
            }]
        );
    } else {
        assert!(matches!(group, Err(StoreError::StalePlan)));
    }
}

#[test]
fn a_new_choice_blocks_a_stale_return_even_if_the_old_version_was_never_sent() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let live = pending(&store, request, plan)?;
    let key = live.latest_selection().expect("pending");
    let binding = live.writers().bindings().next().expect("live");
    store
        .writer
        .transact(move |db| selection_unpinned(db, binding, key))?;
    let ready = retire_writer(&store, &current(&store, &live)?)?;
    let stale =
        CommitPlan::dispatch_returned(&ready, attempt(&ready), key.manifest_id).expect("return");
    let replacement = Choice::choose(request, &ready, 8, &[file(1)]);
    replacement.submit(&store, vec![payload(1, "Album (1)/a")])?;
    assert!(matches!(issue(&store, stale), Err(StoreError::StalePlan)));
    assert!(matches!(
        store.displaced_files(store.history(), &ready),
        Err(StoreError::StalePlan)
    ));
    let current = replacement.plan.next();
    check(&store, current, None);
    let plan = CommitPlan::dispatch(current, attempt(current)).expect("ordinary");
    issue(&store, plan.clone())?;
    let bound = bind(&store, plan.next())?;
    check(&store, &bound, None);
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    check(&store, &bound, None);
    let listing = replacement.listing(&store).expect("replacement visible");
    assert_eq!(
        &*listing.selected,
        &[ito_domain::FileProgress {
            file_id: file(1),
            verified_bytes: None
        }]
    );
    store.close()
}

#[test]
fn a_returned_choice_survives_retirement_and_a_lost_dispatch_without_another_command() -> Result<()>
{
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let live = pending(&store, request, plan)?;
    check(&store, &live, None);
    let key = live.latest_selection().expect("pending");
    let binding = live.writers().bindings().next().expect("live");
    store
        .writer
        .transact(move |db| selection_unpinned(db, binding, key))?;
    let refused = current(&store, &live)?;
    assert_eq!(refused.selection(), None);
    check(&store, &refused, Some(key.manifest_id));
    let ready = retire_writer(&store, &refused)?;
    assert!(matches!(
        store.displaced_files(store.history(), &refused),
        Err(StoreError::StalePlan)
    ));
    assert_eq!(ready.latest_selection(), None);
    check(&store, &ready, Some(key.manifest_id));
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    check(&store, &ready, Some(key.manifest_id));
    let attempt = attempt(&ready);
    let ordinary = CommitPlan::dispatch(&ready, attempt).expect("ordinary");
    let different =
        CommitPlan::dispatch_returned(&ready, attempt, ManifestId::new(20).expect("other"))
            .expect("propose");
    for bad in [ordinary, different] {
        assert!(matches!(issue(&store, bad), Err(StoreError::InvalidPlan)));
        assert_eq!(current(&store, &ready)?, ready);
    }
    let plan = CommitPlan::dispatch_returned(&ready, attempt, key.manifest_id).expect("returned");
    issue(&store, plan.clone())?;
    assert!(matches!(
        issue(&store, plan.clone()),
        Err(StoreError::StalePlan)
    ));
    assert!(matches!(
        store.displaced_files(store.history(), &ready),
        Err(StoreError::StalePlan)
    ));
    assert_eq!(current(&store, &ready)?, *plan.next());
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let dispatched = current(&store, &ready)?;
    assert_eq!(
        dispatched,
        plan.next().mark_uncertain(attempt).expect("lost create")
    );
    check(&store, &dispatched, None);
    let bound = bind(&store, &dispatched)?;
    assert_eq!(bound.selection(), Some(SelectionStatus::Pending(key)));
    assert_eq!(bound.control_version(), live.control_version());
    assert_eq!(bound.completion(), None);
    check(&store, &bound, None);
    let db = open::reader(&path)?;
    for (table, count) in [
        ("operations", 4),
        ("receipts", 4),
        ("selection_rejections", 1),
        ("saved_files", 1),
        ("payload_claims", 1),
    ] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row
                .get::<_, usize>(0))?,
            count
        );
    }
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(current(&store, &bound)?, bound);
    store.close()
}

#[test]
fn a_driver_refusal_cannot_supply_a_returned_selection() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let live = pending(&store, request, plan)?;
    let key = live.latest_selection().expect("pending");
    let binding = live.writers().bindings().next().expect("writer");
    let before = live.clone();
    let epoch = store.history().epoch.get();
    store.writer.transact(move |db| {
        db.execute("INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,manifest_id,selection_version)
            VALUES(?1,?2,?3,'select','not_applied',?4,1)",
        [epoch,binding.attempt.execution.id.get(),binding.id.get(),key.manifest_id.get()])?;
        selection_not_applied(db,&before,binding,key,SelectionRejection::NotApplied)
    })?;
    let refused = current(&store, &live)?;
    check(&store, &refused, None);
    let ready = retire_writer(&store, &refused)?;
    check(&store, &ready, None);
    let plan = CommitPlan::dispatch_returned(&ready, attempt(&ready), key.manifest_id)
        .expect("unsupported return");
    assert!(matches!(issue(&store, plan), Err(StoreError::InvalidPlan)));
    assert_eq!(current(&store, &ready)?, ready);
    store.close()
}

#[test]
fn losing_the_entire_returned_group_after_dispatch_is_not_an_empty_create() -> Result<()> {
    let (directory, mode, request, plan) = example();
    let path = directory.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let live = pending(&store, request, plan)?;
    let key = live.latest_selection().expect("pending");
    let binding = live.writers().bindings().next().expect("live");
    store
        .writer
        .transact(move |db| selection_unpinned(db, binding, key))?;
    let ready = retire_writer(&store, &current(&store, &live)?)?;
    issue(
        &store,
        CommitPlan::dispatch_returned(&ready, attempt(&ready), key.manifest_id).expect("return"),
    )?;
    store.close()?;
    {
        let db = Connection::open(&path)?;
        db.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER,
            false,
        )?;
        db.execute_batch("UPDATE event_cursor SET retained_after=high_water; DELETE FROM events")?;
        for table in [
            "selection_heads",
            "selection_members",
            "selections",
            "content_layouts",
        ] {
            assert_eq!(
                db.execute(
                    &format!("DELETE FROM {table} WHERE execution_id=?1"),
                    [ready.execution().id.get()]
                )?,
                1
            );
        }
    }
    assert!(matches!(
        SqliteStore::open(&path, mode, FixedClock),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}
