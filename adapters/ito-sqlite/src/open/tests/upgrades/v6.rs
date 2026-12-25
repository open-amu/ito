//! Adding selections must preserve pruned history, live file ownership and
//! every stop slot, including gaps that were already legal in v6.

use ito_domain::TaskId;
use rusqlite::Connection;

use super::{CURRENT, existing_mode, fixtures, writer};
use crate::{Result, StoreError};

fn assert_history(db: &Connection) -> Result<()> {
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    let preserved: (u64, u64, u64, u64) = db.query_row(
        "SELECT high_water,retained_after,
             (SELECT seq FROM sqlite_sequence WHERE name='operations'),
             (SELECT seq FROM sqlite_sequence WHERE name='control_actions')
         FROM event_cursor",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    assert_eq!(preserved, (11, 7, 64, 80));
    let log: Vec<(u64, String, u64)> = db
        .prepare("SELECT seq,kind,recorded_at FROM events ORDER BY seq")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(
        log,
        [
            (8, "bound".into(), 108),
            (9, "dispatch".into(), 109),
            (10, "quarantine".into(), 110),
            (11, "remove".into(), 111),
        ]
    );
    assert!(db.prepare(
        "SELECT 1 FROM receipts r JOIN operations o USING(operation_id,principal_id,task_id)
         JOIN executions USING(task_id) JOIN file_manifests m USING(execution_id)
         JOIN artifacts a USING(execution_id) JOIN file_claims USING(execution_id,ordinal,file_token)
         WHERE r.operation_id=22 AND o.kind='create' AND r.request_id=6 AND r.seq=2
           AND r.canonical_version=1 AND r.fingerprint=X'0100000000000000020000000000000002'
           AND m.file_count=1 AND a.path='payload.bin' AND a.kind='payload'",
    )?.exists([])?);
    Ok(())
}

fn assert_stops(db: &Connection) -> Result<()> {
    type Stop = (u64, u64, String, u64, Option<u64>, u64);
    let actions: Vec<Stop> = db
        .prepare(
            "SELECT control_id,binding_id,state,stop_attempt,legacy_stop_attempt,child_count
             FROM control_actions WHERE kind='stop' AND issued_epoch=11 ORDER BY control_id",
        )?
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    assert_eq!(
        actions,
        [
            (1, 9, "stopping".into(), 12, Some(12), 2),
            (2, 10, "drained".into(), 13, None, 1),
            (3, 11, "stopping".into(), 14, None, 3),
        ]
    );
    let children: Vec<[u64; 7]> = db
        .prepare(
            "SELECT control_id,slot,lifetime,native_id,stopped,closed,detached
         FROM control_children ORDER BY control_id,slot",
        )?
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
            [3, 2, 55, 9, 1, 1, 0],
        ]
    );
    Ok(())
}

#[test]
fn upgrading_v6_preserves_receipts_event_age_and_partially_drained_stops() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("state.db");
    fixtures::v6_partial_stop(&path)?;
    for _ in 0..2 {
        let db = writer(&path, existing_mode())?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
            CURRENT
        );
        assert_history(&db)?;
        assert_stops(&db)?;
        for raw in [1, 2] {
            let task_id = TaskId::new(raw).expect("task");
            let task = crate::projection::task(&db, task_id)?.expect("preserved task");
            assert_eq!(task.selection(), None);
        }
        assert!(
            !db.prepare(
                "SELECT 1 FROM events WHERE selection_status IS NOT NULL
                OR manifest_id IS NOT NULL OR selection_version IS NOT NULL
             UNION ALL SELECT 1 FROM control_actions WHERE manifest_id IS NOT NULL
                OR selection_version IS NOT NULL",
            )?
            .exists([])?
        );
    }
    let db = writer(&path, existing_mode())?;
    db.execute("DELETE FROM events WHERE seq=8", [])?;
    assert_eq!(
        db.query_row("SELECT retained_after FROM event_cursor", [], |row| row
            .get::<_, u64>(0))?,
        8
    );
    assert!(
        db.execute(
            "UPDATE control_actions SET state='drained' WHERE control_id=3",
            []
        )
        .is_err()
    );
    assert!(
        db.execute("INSERT INTO control_children VALUES (3,77,90,1,1,1,3)", [])
            .is_err()
    );
    db.execute("INSERT INTO control_children VALUES (3,8,90,1,1,1,0)", [])?;
    drop(db);
    drop(writer(&path, existing_mode())?);
    Ok(())
}

#[test]
fn a_failed_control_rebuild_leaves_the_original_and_its_backup_at_v6() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("state.db");
    let copy = directory.path().join("state.db.before-v6.bak");
    // Collide at the end of the control migration, after both parent
    // tables and the retained log have already been rebuilt.
    fixtures::v6_partial_stop(&path)?.execute_batch(
        "CREATE TRIGGER immutable_control_identity BEFORE UPDATE ON control_children
         BEGIN SELECT 1; END;",
    )?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    for file in [&path, &copy] {
        let db = Connection::open(file)?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, u64>(0))?,
            6
        );
        assert_history(&db)?;
        assert_stops(&db)?;
        assert!(!db.prepare(
            "SELECT 1 FROM pragma_table_info('events') WHERE name='selection_status'
             UNION ALL SELECT 1 FROM pragma_table_info('control_actions') WHERE name='selection_version'
             UNION ALL SELECT 1 FROM sqlite_schema WHERE name='selections'",
        )?.exists([])?);
    }
    let original = std::fs::read(&copy)?;
    Connection::open(&path)?.execute_batch("DROP TRIGGER immutable_control_identity")?;
    let db = writer(&path, existing_mode())?;
    assert_history(&db)?;
    assert_stops(&db)?;
    assert_eq!(std::fs::read(copy)?, original);
    assert!(directory.path().join("state.db.before-v6-2.bak").is_file());
    Ok(())
}
