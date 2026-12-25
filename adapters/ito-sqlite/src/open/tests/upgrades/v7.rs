//! Existing pauses and file claims survive upgrades. They cannot grant a
//! fresh execution or manufacture a checkpoint from a selection readback.

mod capture;

use ito_domain::{Desired, SelectionStatus, TaskId};
use rusqlite::{Connection, OpenFlags};

use super::{CURRENT, existing_mode, fixtures, writer};
use crate::{Result, StoreError, open::tests::create_mode};

const TASK: u64 = (11 << 32) | 42;

fn assert_history(db: &Connection) -> Result<()> {
    assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
    assert!(db.prepare(
        "SELECT 1 FROM tasks t JOIN executions x USING(task_id)
         JOIN claims USING(task_id,execution_id) JOIN bindings b USING(execution_id)
         JOIN file_claims USING(execution_id) JOIN content_layouts l USING(execution_id,binding_id)
         JOIN selection_heads h USING(execution_id) JOIN selections s USING(execution_id,manifest_id,selection_version)
         JOIN selection_members m USING(execution_id,selection_version)
         JOIN payloads p USING(execution_id,file_id)
         JOIN payload_claims c ON c.execution_id=p.execution_id AND c.file_token=p.file_token
         JOIN receipts r ON r.operation_id=s.operation_id
         WHERE t.task_id=?1 AND x.execution_id=?1 AND x.active=1 AND x.generation=1
            AND t.desired='paused' AND t.control_version=3 AND t.revision=7 AND t.updated_seq=7
            AND b.binding_id=17 AND b.paused=1 AND b.active=1
            AND l.manifest_id=71 AND h.selection_version=1 AND h.confirmed_version=1
            AND h.pending_version IS NULL AND h.confirmations=1
            AND p.file_id=X'0000000000000009' AND p.file_token=X'00000000000000000000000000000004'
            AND r.operation_id=65 AND r.request_id=6 AND r.seq=4",
    )?.exists([TASK])?);
    assert!(
        db.prepare(
            "SELECT 1 FROM event_cursor
         WHERE high_water=7 AND retained_after=4
         AND (SELECT count(*) FROM control_actions WHERE state='applied' AND binding_id=17)=2
         AND (SELECT count(*) FROM events WHERE selection_status='confirmed' AND
              manifest_id=71 AND selection_version=1 AND recorded_at=100+seq)=3
         AND (SELECT count(*) FROM events)=3",
        )?
        .exists([])?
    );
    Ok(())
}

fn assert_no_restart(db: &Connection) -> Result<()> {
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
        CURRENT
    );
    assert!(
        !db.prepare("SELECT 1 FROM checkpoints UNION ALL SELECT 1 FROM restarts")?
            .exists([])?
    );
    Ok(())
}

fn assert_upgraded(db: &Connection) -> Result<()> {
    assert_history(db)?;
    assert_no_restart(db)?;
    let task = crate::projection::task(db, TaskId::new(TASK).expect("task"))?.expect("task");
    assert_eq!(task.desired(), Desired::Paused);
    assert_eq!(task.revision().get(), 7);
    assert_eq!(task.control_version().get(), 3);
    let binding = task.writers().bindings().next().expect("writer");
    assert_eq!(task.writers().binding_paused(binding), Some(true));
    let Some(SelectionStatus::Confirmed(key)) = task.selection() else {
        panic!("lost confirmation")
    };
    let (selection, _, payloads) = crate::selection::files(db, binding, key)?;
    assert_eq!(selection.manifest().piece_count(), 2);
    assert_eq!(payloads.len(), 1);
    assert_eq!(payloads[0].file_id.get(), 9);
    assert_eq!(payloads[0].artifact.identity.get(), 4);
    Ok(())
}

#[test]
fn new_profiles_start_without_checkpoints_and_validate_both_tables_on_reopen() -> Result<()> {
    for damage in ["DROP TABLE checkpoints", "DROP TABLE restarts"] {
        let directory = crate::fixture::tempdir()?;
        let path = directory.path().join("state.db");
        assert_no_restart(&writer(&path, create_mode())?)?;
        let db = writer(&path, existing_mode())?;
        assert_no_restart(&db)?;
        db.execute_batch(damage)?;
        drop(db);
        assert!(matches!(
            writer(&path, existing_mode()),
            Err(StoreError::UnsupportedFormat)
        ));
    }
    Ok(())
}

#[test]
fn a_v7_paused_selection_preserves_claims_and_receipts_without_granting_restart() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("state.db");
    fixtures::v7_paused_selection(&path)?;
    assert_upgraded(&writer(&path, existing_mode())?)?;
    assert_upgraded(&writer(&path, existing_mode())?)?;
    let backup = directory.path().join("state.db.before-v7.bak");
    let db = Connection::open_with_flags(backup, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    assert_history(&db)?;
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
        7
    );
    assert!(
        !db.prepare("SELECT 1 FROM sqlite_schema WHERE name IN ('restarts','checkpoints')")?
            .exists([])?
    );
    assert!(!directory.path().join("state.db.before-v7-2.bak").exists());
    Ok(())
}

#[test]
fn a_checkpoint_ddl_failure_rolls_back_the_restart_script_and_keeps_the_v7_backup() -> Result<()> {
    let directory = crate::fixture::tempdir()?;
    let path = directory.path().join("state.db");
    let backup = directory.path().join("state.db.before-v7.bak");
    // Interrupt the second migration after the restart DDL has executed.
    fixtures::v7_paused_selection(&path)?.execute_batch(
        "CREATE TABLE checkpoints(sentinel INTEGER);
         INSERT INTO checkpoints VALUES (73);",
    )?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    for source in [&path, &backup] {
        let db = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert_history(&db)?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
            7
        );
        assert!(
            !db.prepare("SELECT 1 FROM sqlite_schema WHERE name='restarts'")?
                .exists([])?
        );
        assert_eq!(
            db.query_row("SELECT sentinel FROM checkpoints", [], |r| r
                .get::<_, i32>(0))?,
            73
        );
    }
    let original = std::fs::read(&backup)?;
    Connection::open(&path)?.execute_batch("DROP TABLE checkpoints")?;
    assert_upgraded(&writer(&path, existing_mode())?)?;
    assert_upgraded(&writer(&path, existing_mode())?)?;
    assert_eq!(std::fs::read(backup)?, original);
    assert!(directory.path().join("state.db.before-v7-2.bak").is_file());
    Ok(())
}
