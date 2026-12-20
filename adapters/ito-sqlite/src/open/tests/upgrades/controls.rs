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
    let dir = tempfile::tempdir()?;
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
    let dir = tempfile::tempdir()?;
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
