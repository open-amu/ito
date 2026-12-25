//! Rebuilding task and operation tables must preserve every reference and allocation boundary.

use rusqlite::Connection;

use super::{existing_mode, fixtures, writer};
use crate::{Result, StoreError};

fn verify_receipt(db: &Connection) -> Result<()> {
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert!(
        db.prepare(
            "SELECT 1 FROM receipts r
         JOIN operations o USING(operation_id,task_id,principal_id)
         JOIN tasks t USING(task_id)
         JOIN claims c USING(task_id,output_id)
         JOIN events e USING(task_id,seq)
         WHERE r.operation_id=12 AND o.kind='create' AND r.request_id=5
           AND r.fingerprint=X'0100000000000000020000000000000003'
           AND e.kind='create' AND t.desired='run' AND c.output_id=3"
        )?
        .exists([])?
    );
    Ok(())
}

#[test]
fn migrating_v4_preserves_receipts_and_operation_high_water() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v4_accepted_creation(&path)?;
    let db = writer(&path, existing_mode())?;
    verify_receipt(&db)?;
    let insert = "INSERT INTO operations(task_id,principal_id,kind) SELECT task_id,3,?1 FROM tasks";
    assert!(db.execute(insert, ["create"]).is_err());
    for (expected, kind) in [(65, "pause"), (66, "resume"), (67, "pause"), (68, "remove")] {
        assert_eq!(db.execute(insert, [kind])?, 1);
        assert_eq!(db.last_insert_rowid(), expected);
    }
    assert!(db.execute(insert, ["remove"]).is_err());
    assert_eq!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, u32>(0))?,
        1
    );
    assert_eq!(
        db.query_row("PRAGMA defer_foreign_keys", [], |r| r.get::<_, u32>(0))?,
        0
    );
    Ok(())
}

#[test]
fn a_later_migration_failure_restores_both_rebuilt_tables() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v4_accepted_creation(&path)?
        .execute_batch("CREATE TABLE control_actions(fault INTEGER)")?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    let db = Connection::open(&path)?;
    verify_receipt(&db)?;
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))?,
        4
    );
    assert!(
        db.execute(
            "UPDATE tasks SET desired='paused',control_version=2,revision=2",
            []
        )
        .is_err()
    );
    assert!(
        db.execute(
            "INSERT INTO operations(task_id,principal_id,kind) SELECT task_id,3,'pause' FROM tasks",
            []
        )
        .is_err()
    );
    drop(db);
    let backup = Connection::open(dir.path().join("state.db.before-v4.bak"))?;
    verify_receipt(&backup)
}

#[test]
fn v4_writer_history_has_no_pause_or_resume_requests_or_confirmed_pauses() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v4_writer_history(&path)?.execute_batch("DELETE FROM events;")?;
    let db = writer(&path, existing_mode())?;
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
        crate::open::schema::CURRENT
    );
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    let counts: (u32, u32, u32) = db.query_row(
        "SELECT
           (SELECT count(*) FROM tasks WHERE pause_requests=0 AND resume_requests=0
              AND pause_changes=0 AND verified_cycles=0 AND released=0),
           (SELECT count(*) FROM bindings WHERE paused=0),
           (SELECT count(*) FROM inventories WHERE deferred_at=0)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(counts, (2, 3, 2));
    let id = ito_domain::TaskId::new(1).expect("task");
    let task = crate::projection::task(&db, id)?.expect("preserved after pruning");
    assert_eq!(task.desired(), ito_domain::Desired::Removed);
    assert_eq!(task.control_version().get(), 2);
    assert_eq!(task.revision().get(), 9);
    drop(db);
    let db = writer(&path, existing_mode())?;
    assert_eq!(crate::projection::task(&db, id)?, Some(task));
    Ok(())
}

#[test]
fn failed_stop_adoption_rolls_back_all_v5_schema_and_data_changes() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v4_writer_history(&path)?.execute_batch(
        "UPDATE outbox SET state='dispatching',result=NULL WHERE effect_id=3;
         CREATE TRIGGER abort_adoption BEFORE UPDATE OF state ON outbox
         WHEN OLD.effect_id=3 AND NEW.state='uncertain'
         BEGIN SELECT RAISE(ABORT, 'injected adoption failure'); END;",
    )?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    for file in [path, dir.path().join("state.db.before-v4.bak")] {
        let db = Connection::open(file)?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))?,
            4
        );
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
        assert!(
            !db.prepare(
                "SELECT 1 FROM sqlite_schema WHERE name IN ('control_actions','recovery_barrier')
             UNION ALL SELECT 1 FROM pragma_table_info('tasks') WHERE name='pause_requests'
             UNION ALL SELECT 1 FROM pragma_table_info('inventories') WHERE name='deferred_at'
             UNION ALL SELECT 1 FROM pragma_table_info('bindings') WHERE name='paused'"
            )?
            .exists([])?
        );
        assert!(
            db.prepare(
                "SELECT 1 FROM outbox o JOIN attempts a USING(execution_id,effect_id)
             WHERE o.effect_id=3 AND o.state='dispatching' AND o.last_attempt=12
             AND a.attempt=12 AND a.was_uncertain=0"
            )?
            .exists([])?
        );
    }
    Ok(())
}
