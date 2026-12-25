//! v5 required every sealed child in one transaction. Starting with v6,
//! absent slots can be pages still to be inspected.

use rusqlite::Connection;

use super::{existing_mode, fixtures, writer};
use crate::{Result, StoreError};

#[test]
fn upgrading_v5_assigns_slots_per_action_without_losing_child_progress() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v5_stop_children(&path)?;
    for _ in 0..2 {
        let db = writer(&path, existing_mode())?;
        let mut query = db.prepare(
            "SELECT control_id,slot,lifetime,native_id,stopped,closed,detached
             FROM control_children ORDER BY control_id,slot",
        )?;
        let children: Vec<[u64; 7]> = query
            .query_map([], |row| {
                Ok([
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ])
            })?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(
            children,
            [
                [1, 0, 41, 5, 1, 1, 1],
                [1, 1, 82, 4, 1, 0, 0],
                [2, 0, 82, 4, 1, 1, 1],
            ]
        );
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    }
    Ok(())
}

#[test]
fn an_incomplete_v5_list_cannot_be_reinterpreted_as_a_pending_page() -> Result<()> {
    for damage in [
        "DELETE FROM control_children WHERE control_id=1 AND lifetime=41",
        "UPDATE control_actions SET child_count=NULL WHERE control_id=1",
        "UPDATE control_children SET detached=0 WHERE control_id=2",
    ] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("state.db");
        fixtures::v5_stop_children(&path)?.execute_batch(damage)?;
        let bytes = std::fs::read(&path)?;
        assert!(matches!(
            writer(&path, existing_mode()),
            Err(StoreError::Corrupt)
        ));
        assert_eq!(std::fs::read(&path)?, bytes);
        assert!(!dir.path().join("state.db.before-v5.bak").exists());
    }
    Ok(())
}

#[test]
fn a_failed_slot_migration_restores_the_complete_old_list_and_its_backup() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    // Collide after the v5 child table has been dropped.
    fixtures::v5_stop_children(&path)?.execute_batch(
        "CREATE TRIGGER guard_stop_drain BEFORE UPDATE ON control_actions
         BEGIN SELECT 1; END;",
    )?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    for file in [&path, &dir.path().join("state.db.before-v5.bak")] {
        let db = Connection::open(file)?;
        let old: (i32, u64, u64) = db.query_row(
            "SELECT user_version,(SELECT count(*) FROM control_children),
             (SELECT count(*) FROM pragma_table_info('control_children') WHERE name='slot')
             FROM pragma_user_version",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(old, (5, 3, 0));
        assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    }
    Connection::open(&path)?.execute_batch("DROP TRIGGER guard_stop_drain")?;
    drop(writer(&path, existing_mode())?);
    Ok(())
}

#[test]
fn the_store_rejects_reassigned_children_regressions_and_premature_retirement() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v5_stop_children(&path)?;
    let db = writer(&path, existing_mode())?;
    for invalid in [
        "UPDATE control_actions SET child_count=1 WHERE control_id=1",
        "UPDATE control_children SET native_id=42 WHERE control_id=1 AND slot=0",
        "UPDATE control_children SET slot=2 WHERE control_id=1 AND slot=1",
        "UPDATE control_children SET stopped=0 WHERE control_id=1",
        "DELETE FROM control_children WHERE control_id=1",
        "UPDATE control_actions SET state='drained' WHERE control_id=1",
        "INSERT INTO control_children VALUES (1,99,20,1,1,1,2)",
    ] {
        assert!(db.execute_batch(invalid).is_err(), "{invalid}");
    }
    drop(db);
    drop(writer(&path, existing_mode())?);
    Ok(())
}

#[test]
fn a_v6_gap_must_leave_space_for_each_missing_lifetime() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v4_writer_history(&path)?;
    writer(&path, existing_mode())?.execute_batch(
        "UPDATE control_actions SET child_count=3 WHERE control_id=1;
         INSERT INTO control_children VALUES (1,10,4,1,1,1,2);",
    )?;
    // Lifetime 9 at slot zero leaves no possible lifetime for slot one.
    writer(&path, existing_mode())?
        .execute_batch("INSERT INTO control_children VALUES (1,9,5,1,1,1,0);")?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}
