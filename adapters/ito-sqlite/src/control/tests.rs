//! Verify physical control correlation independently of runtime filtering.

mod completion;
mod interruption;
mod replay;
mod safety;

use super::{action, recover, reply, verify_action};
use crate::{OpenMode, Result, StoreError, open, projection};
use ito_domain::{
    Binding, ManifestId, SelectionKey, SelectionStatus, SelectionVersion, Task, TaskId,
};
use ito_ports::{
    control::{Action, ActionKind, Outcome, Pending, Progress, Report},
    store::{History, ProfileId, StoreEpoch},
};
use rusqlite::Connection;

fn task(db: &Connection) -> Task {
    let task_id = TaskId::new(1).expect("task");
    projection::task(db, task_id)
        .expect("rebuild")
        .expect("current")
}

fn issued() -> Result<(Connection, Action)> {
    let profile = ProfileId::new(1).expect("profile");
    let epoch = StoreEpoch::new(1).expect("history");
    let history = History { profile, epoch };
    let db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON")?;
    let tx = db.unchecked_transaction()?;
    open::activate(&tx, OpenMode::Create { profile, epoch }, 0)?;
    tx.execute_batch(include_str!("tests/fixtures/pending_selection.sql"))?;
    let binding = task(&tx).writers().bindings().next().expect("bound writer");
    let action = issue(&tx, history, binding)?;
    tx.commit()?;
    Ok((db, action))
}

fn issue(db: &Connection, history: History, binding: Binding) -> Result<Action> {
    let proposal = verify_action(db, history, binding)?;
    assert!(matches!(proposal.kind(), ActionKind::Select(_)));
    action::reserve(db, history, proposal)
}

fn record(
    db: &Connection,
    expected: Option<Action>,
    action: Action,
    outcome: Outcome,
) -> Result<Option<Progress>> {
    let tx = db.unchecked_transaction()?;
    let result = reply::apply(&tx, action.history, expected, &Report { action, outcome })?;
    tx.commit()?;
    Ok(result)
}

fn selected() -> Outcome {
    Outcome::Selected {
        enabled: vec![true, false, false],
    }
}

fn count(db: &Connection, table: &str) -> u64 {
    db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .expect("count")
}

fn key(action: Action) -> SelectionKey {
    let ActionKind::Select(key) = action.kind else {
        panic!("issued selection");
    };
    key
}

fn pending(db: &Connection, action: Action) -> Result<Option<Pending>> {
    action::pending(db, action.history, action.binding)
}

#[test]
fn a_recovered_selection_is_only_inspected_until_the_full_priorities_are_known() -> Result<()> {
    let (db, action) = issued()?;
    let before = task(&db);
    assert_eq!(pending(&db, action)?, Some(Pending::Dispatching));
    recover(&db)?;
    let query = Pending::Inspect { action, offset: 0 };
    for outcome in [Outcome::Applied, Outcome::Unknown] {
        assert_eq!(pending(&db, action)?, Some(query));
        assert_eq!(
            record(&db, Some(action), action, outcome)?,
            Some(Progress::Uncertain)
        );
        assert!(matches!(
            issue(&db, action.history, action.binding),
            Err(StoreError::StalePlan)
        ));
        assert_eq!(count(&db, "events"), 0);
        assert_eq!(task(&db), before);
    }
    assert_eq!(pending(&db, action)?, Some(query));
    assert_eq!(
        record(&db, Some(action), action, selected())?,
        Some(Progress::Applied)
    );
    assert_eq!(pending(&db, action)?, None);
    let after = task(&db);
    assert_eq!(
        after.selection(),
        Some(SelectionStatus::Confirmed(key(action)))
    );
    assert_eq!(after.control_version(), before.control_version());
    assert_eq!(after.revision().get(), before.revision().get() + 1);
    assert_eq!(count(&db, "events"), 1);
    assert_eq!(count(&db, "control_actions"), 1);
    assert_eq!(count(&db, "payload_claims"), 1);
    Ok(())
}

#[test]
fn a_failed_terminal_write_cannot_leave_confirmed_priorities_without_a_finished_action()
-> Result<()> {
    let (db, action) = issued()?;
    let before = task(&db);
    db.execute_batch(
        "CREATE TRIGGER fail_terminal BEFORE UPDATE ON control_actions
        WHEN NEW.state='applied' BEGIN SELECT RAISE(ABORT,'fault'); END;",
    )?;
    assert!(matches!(
        record(&db, None, action, selected()),
        Err(StoreError::Database(_))
    ));
    assert_eq!(task(&db), before);
    assert_eq!(count(&db, "events"), 0);
    assert_eq!(pending(&db, action)?, Some(Pending::Dispatching));
    db.execute_batch("DROP TRIGGER fail_terminal")?;
    assert_eq!(
        record(&db, None, action, selected())?,
        Some(Progress::Applied)
    );
    assert_eq!(count(&db, "events"), 1);
    Ok(())
}
