//! A pre-v5 stop may already have reached the driver. Upgrading grants
//! inspection of its original lifetime, never automatic proof of closure.

use std::num::NonZeroU64;

use ito_domain::{Attempt, Binding, BindingId, CreateAttempt, TaskId};
use ito_ports::{
    clock::Clock,
    control::{
        Action, ActionKind, Child, ControlStore, Outcome, Pending, Progress, Proposal, Report,
    },
    store::{History, StoreFailure},
};

use super::super::{epoch, profile};
use super::{existing_mode, fixtures};
use crate::{Result, SqliteStore};

struct Time;

impl Clock for Time {
    fn now(&self) -> u64 {
        150
    }
}

fn history() -> History {
    History {
        profile: profile(7),
        epoch: epoch(11),
    }
}

fn writers(store: &SqliteStore) -> Result<(Binding, Binding)> {
    let id = TaskId::new(1).expect("task");
    let task = store
        .read(|db| crate::projection::task(db, id))?
        .expect("task 1");
    let current = Binding {
        attempt: CreateAttempt {
            execution: task.execution(),
            number: task.last_attempt().expect("latest"),
        },
        id: BindingId::new(10).expect("second binding"),
    };
    Ok((task.writers().historical()[0], current))
}

fn inspect(store: &SqliteStore, binding: Binding) -> Action {
    let facts = store
        .control_snapshot(history(), binding)
        .expect("active binding");
    let Some(Pending::Inspect { action, offset: 0 }) = facts.pending else {
        panic!("legacy stop must be inspected");
    };
    let proposal = Proposal::for_binding(&facts.task, binding).expect("removed");
    assert_eq!(
        store.begin_control(history(), proposal),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(action.kind, ActionKind::Stop);
    assert_eq!(action.binding, binding);
    assert_eq!(action.history, history());
    assert_eq!(action.legacy_stop_attempt, Attempt::new(12));
    action
}

fn report(action: Action, outcome: Outcome) -> Report {
    Report { action, outcome }
}

fn drained(action: Action) -> Report {
    report(
        action,
        Outcome::stopping(vec![Child {
            lifetime: BindingId::new(91).expect("child"),
            native: NonZeroU64::MIN,
            stopped: true,
            closed: true,
            detached: true,
        }]),
    )
}

#[test]
fn accepted_legacy_stop_requires_a_fresh_lookup_and_sealed_children() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v4_writer_history(&path)?;
    let store = SqliteStore::open(&path, existing_mode(), Time)?;
    let (binding, _) = writers(&store)?;
    let action = inspect(&store, binding);
    assert_eq!(
        store.finish_control(history(), action, report(action, Outcome::Unknown)),
        Ok(Progress::Stopping)
    );
    assert_eq!(
        store.record_control(history(), drained(action)),
        Err(StoreFailure::UnmatchedReply)
    );
    for invalid in [None, Attempt::new(13)] {
        let wrong = Action {
            legacy_stop_attempt: invalid,
            ..action
        };
        assert_eq!(
            store.finish_control(history(), wrong, drained(wrong)),
            Err(StoreFailure::UnmatchedReply)
        );
    }
    assert_eq!(inspect(&store, binding), action);
    store.close()?;

    let store = SqliteStore::open(&path, existing_mode(), Time)?;
    assert_eq!(inspect(&store, binding), action);
    for _ in 0..2 {
        assert_eq!(
            store.finish_control(history(), action, drained(action)),
            Ok(Progress::Drained)
        );
    }
    let facts = store.control_snapshot(history(), binding).expect("retired");
    assert!(facts.retired);
    assert_eq!(facts.pending, None);
    let counts: (u64, u64, u64) = store.read(|db| {
        Ok(db.query_row(
            "SELECT (SELECT count(*) FROM control_actions),
                (SELECT count(*) FROM attempts WHERE effect_id=3),
                (SELECT count(*) FROM control_children)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?)
    })?;
    assert_eq!(counts, (1, 1, 1));
    Ok(())
}

#[test]
fn a_v5_legacy_stop_resumes_at_the_first_child_still_holding_a_handle() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v5_stop_children(&path)?;
    let store = SqliteStore::open(&path, existing_mode(), Time)?;
    let (binding, _) = writers(&store)?;
    let facts = store
        .control_snapshot(history(), binding)
        .expect("preserved stop");
    let Some(Pending::Inspect { action, offset: 1 }) = facts.pending else {
        panic!("only the second child still needs inspection");
    };
    assert_eq!(action.legacy_stop_attempt, Attempt::new(12));
    let remaining = Outcome::Stopping {
        total: 2,
        offset: 1,
        children: vec![Child {
            lifetime: BindingId::new(82).expect("child"),
            native: NonZeroU64::new(4).expect("handle"),
            stopped: true,
            closed: true,
            detached: true,
        }],
    };
    assert_eq!(
        store.finish_control(history(), action, report(action, remaining)),
        Ok(Progress::Drained)
    );
    store.close()?;

    let store = SqliteStore::open(&path, existing_mode(), Time)?;
    let facts = store.control_snapshot(history(), binding).expect("retired");
    assert!(facts.retired);
    assert_eq!(facts.pending, None);
    Ok(())
}

#[test]
fn interrupted_legacy_stops_retain_their_attempt_until_non_execution_is_proven() -> Result<()> {
    for state in ["dispatching", "uncertain", "superseded"] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("state.db");
        fixtures::v2_writer_history(&path)?.execute(
            "UPDATE outbox SET state=?1,result=NULL WHERE effect_id=3",
            [state],
        )?;
        let store = SqliteStore::open(&path, existing_mode(), Time)?;
        let (binding, _) = writers(&store)?;
        let action = inspect(&store, binding);
        assert_eq!(
            store.finish_control(history(), action, report(action, Outcome::Unknown)),
            Ok(Progress::Uncertain)
        );
        assert_eq!(inspect(&store, binding), action);
        assert_eq!(
            store.finish_control(history(), action, report(action, Outcome::NotApplied)),
            Ok(Progress::NotApplied)
        );
        let facts = store
            .control_snapshot(history(), binding)
            .expect("verified absence");
        let proposal = Proposal::for_binding(&facts.task, binding).expect("stop due");
        let fresh = store.begin_control(history(), proposal).expect("retry");
        assert_ne!(fresh.id, action.id);
        assert_eq!(fresh.legacy_stop_attempt, None);
        assert_eq!(
            store.finish_control(history(), fresh, drained(fresh)),
            Ok(Progress::Drained)
        );
    }
    Ok(())
}

#[test]
fn legacy_refusals_keep_their_reason_and_unsent_stops_can_be_replanned() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v4_writer_history(&path)?.execute_batch(
        "UPDATE outbox SET result='rejected',rejection_code=33 WHERE effect_id=3;
         UPDATE outbox SET state='superseded' WHERE effect_id=4;",
    )?;
    let store = SqliteStore::open(&path, existing_mode(), Time)?;
    let (old, current) = writers(&store)?;
    for binding in [old, current] {
        let facts = store
            .control_snapshot(history(), binding)
            .expect("retryable");
        assert_eq!(facts.pending, None);
        let proposal = Proposal::for_binding(&facts.task, binding).expect("stop due");
        let action = store
            .begin_control(history(), proposal)
            .expect("new stop action");
        assert_eq!(action.legacy_stop_attempt, None);
    }
    let code: u64 = store.read(|db| {
        Ok(db.query_row(
            "SELECT legacy_rejection_code FROM control_actions
         WHERE legacy_stop_attempt=12 AND state='not_applied'",
            [],
            |row| row.get(0),
        )?)
    })?;
    assert_eq!(code, 33);
    Ok(())
}

#[test]
fn v4_stops_for_different_writers_keep_their_own_attempts_and_progress() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v4_writer_history(&path)?.execute_batch(
        "INSERT INTO attempts(execution_id,attempt,effect_id,generation,instance_id,instance_epoch,ordinal)
         VALUES(1,13,4,1,5,6,1);
         UPDATE outbox SET state='dispatching',last_attempt=13 WHERE effect_id=4;",
    )?;
    let store = SqliteStore::open(&path, existing_mode(), Time)?;
    let (old, current) = writers(&store)?;
    let accepted = inspect(&store, old);
    let Some(Pending::Inspect {
        action: interrupted,
        offset: 0,
    }) = store
        .control_snapshot(history(), current)
        .expect("current")
        .pending
    else {
        panic!("interrupted stop lost its identity");
    };
    assert_ne!(interrupted.id, accepted.id);
    assert_eq!(interrupted.legacy_stop_attempt, Attempt::new(13));
    assert_eq!(
        store.finish_control(
            history(),
            interrupted,
            report(interrupted, Outcome::Unknown)
        ),
        Ok(Progress::Uncertain)
    );
    assert_eq!(
        store.finish_control(history(), accepted, drained(accepted)),
        Ok(Progress::Drained)
    );
    store.close()?;

    let store = SqliteStore::open(&path, existing_mode(), Time)?;
    assert!(store.control_snapshot(history(), old).expect("old").retired);
    assert_eq!(
        store
            .control_snapshot(history(), current)
            .expect("current")
            .pending,
        Some(Pending::Inspect {
            action: interrupted,
            offset: 0
        })
    );
    assert_eq!(
        store.finish_control(history(), interrupted, drained(interrupted)),
        Ok(Progress::Drained)
    );
    Ok(())
}
