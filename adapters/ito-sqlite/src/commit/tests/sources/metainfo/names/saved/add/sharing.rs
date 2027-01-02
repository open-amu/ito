//! The original request and each later edit survive pruning independently
//! of the current writer, grant or checkpoint serial.

mod checkpoint;
mod event;
mod interruption;

use super::*;
use crate::checkpoint::sharing::{intent, policy};
use ito_domain::{ControlVersion, SharingGoal, SharingPolicy};
use ito_ports::{acceptance::ConfigureTask, sharing::SharingIntent};

fn enabled() -> SharingIntent {
    SharingIntent::new(&SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS))
}

fn uploading() -> InitialSelection {
    InitialSelection {
        sharing: enabled(),
        ..initial(Start::Paused)
    }
}

fn edit(base: Request, task: &Task, number: u64, policy: SharingIntent) -> (Request, CommitPlan) {
    let command = ConfigureTask {
        request: RequestId::new(number).expect("id"),
        task: task.execution().task,
        expected: task.control_version(),
        setting: ito_ports::acceptance::TaskSetting::Sharing(policy),
    };
    (
        Request {
            command: Command::ConfigureTask(command.clone()),
            ..base
        },
        CommitPlan::configure_task(task, command).expect("sharing command"),
    )
}

#[test]
fn sharing_intents_replay_the_exact_historical_policy_after_selection_and_restore() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let copy = dir.path().join("copy.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (receipt, task) = add_with(&store, request.clone(), create, uploading())?;
    let history = store.history();
    let db = Connection::open(&path)?;
    let at = |version| {
        intent(
            &db,
            receipt.task,
            ControlVersion::new(version).expect("version"),
        )
    };
    let off = SharingIntent::default();
    assert_eq!(at(1)?, Some(enabled()));
    let (request_off, disable) = edit(request.clone(), &task, 7, off);
    let (wrong, same) = edit(request.clone(), &task, 7, enabled());
    assert_eq!(
        store.commit(wrong.clone(), same.clone()),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(
        store.commit(request_off.clone(), same),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(
        store.prepare(request_off.clone()),
        Ok(Admission::Intent(Some(task.clone())))
    );
    let accepted = store
        .commit(request_off.clone(), disable.clone())
        .expect("changed");
    assert_eq!(accepted.control_version.get(), 2);
    assert_eq!(accepted.revision.get(), 2);
    assert_eq!(accepted.sequence.get(), 2);
    assert_eq!(
        store.setting_edits(history, disable.next(), task.control_version()),
        Ok(true)
    );
    assert_eq!(
        store.setting_edits(history, &task, task.control_version()),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(
        store.added(
            request.scope,
            root(),
            &[target()],
            &initial(Start::Paused),
            false
        ),
        Err(StoreFailure::RequestConflict)
    );
    assert_eq!(
        store
            .added(request.scope, root(), &[target()], &uploading(), false)
            .expect("original upload")
            .expect("retained")
            .0,
        receipt
    );
    let choose = Choice::choose(request.clone(), disable.next(), 8, &[file(3)]);
    let changed = choose.submit(&store, vec![payload(3, "Album/c")])?;
    let manual = SharingIntent::new(&SharingPolicy::DuringDownload(SharingGoal::MANUAL_STOP));
    let (on, enable) = edit(request.clone(), choose.plan.next(), 9, manual);
    let (loser, late) = edit(request.clone(), choose.plan.next(), 10, manual);
    let fresh = store.commit(on, enable.clone()).expect("on");
    assert_eq!(fresh.control_version.get(), 4);
    assert_eq!(fresh.revision.get(), 4);
    assert_eq!(store.commit(loser, late), Err(StoreFailure::StalePlan));
    assert_eq!(
        store.setting_edits(history, enable.next(), accepted.control_version),
        Ok(false)
    );
    assert_eq!(
        store.setting_edits(history, enable.next(), changed.control_version),
        Ok(true)
    );
    for (v, value) in [(1, enabled()), (2, off), (3, off), (4, manual)] {
        assert_eq!(at(v)?, Some(value));
    }
    assert_eq!(
        store.prepare(wrong.clone()),
        Err(StoreFailure::RequestConflict)
    );
    assert_eq!(
        store.commit(wrong, disable.clone()),
        Err(StoreFailure::RequestConflict)
    );
    assert_eq!(
        store.commit(request_off.clone(), disable.clone()),
        Ok(accepted)
    );
    assert_eq!(current(&store, &task)?, *enable.next());
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM events WHERE kind='configure_sharing'",
            [],
            |r| r.get::<_, u32>(0)
        )?,
        2
    );
    assert!(!db.prepare("SELECT 1 FROM sharing_settings")?.exists([])?);
    assert!(!db.prepare("SELECT 1 FROM checkpoints")?.exists([])?);
    assert_eq!(db.execute("DELETE FROM events", [])?, 4);
    drop(db);
    store.backup(&copy)?;
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(store.commit(request_off.clone(), disable), Ok(accepted));
    assert_eq!(current(&store, &task)?, *enable.next());
    let (change, disable) = edit(request.clone(), enable.next(), 11, off);
    store
        .commit(change, disable)
        .expect("change displaced copy");
    store.close()?;
    let restored = SqliteStore::restore(&path, &copy, None, FixedClock)?;
    assert_eq!(restored.prepare(request_off), Err(StoreFailure::WrongEpoch));
    assert_eq!(
        restored.setting_edits(history, enable.next(), changed.control_version),
        Err(StoreFailure::WrongEpoch)
    );
    let scope = restored.authorize(request.scope.principal)?;
    let db = Connection::open(&path)?;
    assert_eq!(
        policy(&db, restored.history(), receipt.task, fresh.control_version)?,
        manual
    );
    assert_eq!(
        current(&restored, &task)?,
        enable.next().freeze_after_restore().expect("held")
    );
    assert_eq!(
        restored.added(scope, root(), &[target()], &initial(Start::Paused), false),
        Err(StoreFailure::RequestConflict)
    );
    assert_eq!(
        restored
            .added(scope, root(), &[target()], &uploading(), false)
            .expect("replay")
            .expect("found")
            .0,
        receipt
    );
    restored.close()
}

#[test]
fn sharing_intents_are_checked_after_pruning_and_reopen() -> Result<()> {
    for (guard, sql) in [
        (
            "protect_sharing_intent",
            "UPDATE sharing_intents SET policy=zeroblob(35) WHERE control_version=3",
        ),
        (
            "protect_sharing_intent",
            "PRAGMA ignore_check_constraints=ON; UPDATE sharing_intents SET digest=zeroblob(31)",
        ),
        (
            "protect_sharing_intent",
            "PRAGMA ignore_check_constraints=ON; UPDATE sharing_intents SET policy=zeroblob(34)",
        ),
        (
            "retain_sharing_intent",
            "DELETE FROM sharing_intents WHERE control_version=1",
        ),
        (
            "retain_sharing_intent",
            "DELETE FROM sharing_intents WHERE control_version=2",
        ),
        (
            "retain_sharing_intent",
            "DELETE FROM sharing_intents WHERE control_version=2; UPDATE operations SET kind='resume' WHERE operation_id=2",
        ),
        (
            "",
            "UPDATE operations SET kind='resume' WHERE operation_id=2",
        ),
        (
            "",
            "UPDATE receipts SET fingerprint=zeroblob(17) WHERE control_version=2",
        ),
        (
            "",
            "UPDATE receipts SET request_id=99 WHERE control_version=2",
        ),
    ] {
        let (dir, mode, request, create) = example();
        let path = dir.path().join("profile.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        let (_, task) = add_with(&store, request.clone(), create, uploading())?;
        let (off, disable) = edit(request.clone(), &task, 10, SharingIntent::default());
        store.commit(off, disable.clone()).expect("disable");
        let (on, enable) = edit(request, disable.next(), 11, enabled());
        store.commit(on, enable).expect("enable");
        store.close()?;
        let db = Connection::open(&path)?;
        for query in [
            "UPDATE sharing_intents SET policy=policy",
            "DELETE FROM sharing_intents",
            "INSERT OR REPLACE INTO sharing_intents SELECT * FROM sharing_intents",
        ] {
            assert!(db.execute(query, []).is_err(), "{query}");
        }
        assert_eq!(db.execute("DELETE FROM events", [])?, 3);
        if guard.is_empty() {
            assert_eq!(db.execute(sql, [])?, 1);
        } else {
            damage(&db, guard, sql)?;
        }
        drop(db);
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
fn the_owner_must_still_be_authorized_when_committing_or_replaying_a_sharing_edit() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (_, task) = add(&store, request.clone(), create, Start::Run)?;
    let (on, enable) = edit(request, &task, 8, enabled());
    assert_eq!(
        store.prepare(on.clone()),
        Ok(Admission::Intent(Some(task.clone())))
    );
    let scope = store.authorize(PrincipalId::new(9).expect("different principal"))?;
    let foreign = Request {
        scope,
        window: store.issue_window(scope, NonZeroU32::new(10).expect("ttl"))?,
        ..on.clone()
    };
    assert_eq!(store.prepare(foreign.clone()), Ok(Admission::Intent(None)));
    assert_eq!(
        store.commit(foreign, enable.clone()),
        Err(StoreFailure::Unauthorized)
    );
    store.revoke(on.scope.principal)?;
    assert_eq!(
        store.commit(on.clone(), enable.clone()),
        Err(StoreFailure::Unauthorized)
    );
    let db = open::reader(&path)?;
    assert_acceptance(&db, 1);
    assert!(!db.prepare("SELECT 1 FROM sharing_intents")?.exists([])?);
    let renewed = Request {
        scope: store.authorize(on.scope.principal)?,
        ..on.clone()
    };
    let accepted = store
        .commit(renewed.clone(), enable.clone())
        .expect("new grant");
    store.revoke(on.scope.principal)?;
    assert_eq!(
        store.prepare(renewed.clone()),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        store.commit(renewed, enable.clone()),
        Err(StoreFailure::Unauthorized)
    );
    let restored = Request {
        scope: store.authorize(on.scope.principal)?,
        ..on
    };
    assert_eq!(store.commit(restored, enable.clone()), Ok(accepted));
    assert_eq!(current(&store, &task)?, *enable.next());
    store.close()
}
