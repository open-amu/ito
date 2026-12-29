//! A v13 exit remains a release. Only a new transaction can add an
//! unsent successor, and the edge must survive retention of the event.

use super::{Result, existing_mode, fixtures, writer};
use crate::StoreError;

#[test]
fn the_unsent_successor_survives_event_pruning_but_not_a_damaged_retirement_link() -> Result<()> {
    use crate::{commit, projection};
    use ito_domain::{ExecutionId, Generation, InstanceEpoch, TaskId};
    use ito_ports::store::CommitPlan;

    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v13_released_create(&path)?;
    let task = TaskId::new((11 << 32) | 42).expect("live task");
    let mut db = writer(&path, existing_mode())?;
    let prior = projection::task(&db, task)?.expect("active");
    let mut successor = prior.execution();
    successor.id = ExecutionId::new(db.query_row(
        "SELECT (store_epoch << 32) | (serial+1) FROM identity_sequence",
        [],
        |row| row.get(0),
    )?)
    .expect("next execution");
    successor.generation =
        Generation::new(successor.generation.get() + 1).expect("next generation");
    successor.session.epoch =
        InstanceEpoch::new(successor.session.epoch.get() + 1).expect("new session");
    let plan = CommitPlan::retire(
        &prior,
        successor,
        ito_domain::RetirementCompletion::Preserve,
    )
    .expect("unreleased task");
    let tx = db.transaction()?;
    commit::retire(&tx, &plan)?;
    tx.commit()?;
    drop(db);
    let db = writer(&path, existing_mode())?;
    assert_eq!(projection::task(&db, task)?.as_ref(), Some(plan.next()));
    db.execute("DELETE FROM events", [])?;
    drop(db);
    let db = writer(&path, existing_mode())?;
    assert_eq!(projection::task(&db, task)?.as_ref(), Some(plan.next()));
    let protection: String = db.query_row(
        "SELECT sql FROM sqlite_schema WHERE name='protect_retirement_update'",
        [],
        |row| row.get(0),
    )?;
    db.execute_batch("DROP TRIGGER protect_retirement_update; UPDATE retirements SET meter_serial=meter_serial+1;")?;
    db.execute_batch(&protection)?;
    drop(db);
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}

#[test]
fn upgrading_an_exit_adds_no_retirement_and_requires_its_guards_on_reopen() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v13_released_create(&path)?;
    for _ in 0..2 {
        let db = writer(&path, existing_mode())?;
        assert!(!db.prepare("SELECT 1 FROM retirements")?.exists([])?);
        assert!(
            db.prepare("SELECT 1 FROM committed_create_exits WHERE purpose='release'")?
                .exists([])?
        );
    }
    writer(&path, existing_mode())?.execute_batch("DROP TRIGGER guard_retirement")?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::UnsupportedFormat)
    ));
    Ok(())
}

#[test]
fn failed_retirement_ddl_keeps_the_original_format_and_the_isolated_backup() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let backup = dir.path().join("profile.db.before-v13.bak");
    fixtures::v13_released_create(&path)?.execute_batch(
        "CREATE TRIGGER guard_retirement BEFORE DELETE ON attempts
         BEGIN SELECT RAISE(ABORT,'fixture'); END;",
    )?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    for input in [&path, &backup] {
        let db = rusqlite::Connection::open_with_flags(
            input,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
            13
        );
        assert!(
            !db.prepare(
                "SELECT 1 FROM sqlite_schema WHERE name IN ('retirements','task_metainfo')"
            )?
            .exists([])?
        );
    }
    Ok(())
}
