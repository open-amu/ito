//! v8 restart grants always carried pause intent. Migration must keep the
//! exact sealed source through recheck, including after event retention.

use super::{CURRENT, existing_mode, fixtures, writer};
use crate::{Result, SqliteStore, StoreError, open::tests::create_mode, projection};
use ito_domain::{Desired, TaskId};
use ito_ports::{checkpoint::CheckpointStore, clock::Clock};
use rusqlite::{Connection, OpenFlags};

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> u64 {
        113
    }
}

#[test]
fn new_profiles_require_both_restart_guards_on_reopen() -> Result<()> {
    for damage in [
        "DROP VIEW restart_sources",
        "DROP TRIGGER immutable_restart_intent",
    ] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state.db");
        let db = writer(&path, create_mode())?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
            CURRENT
        );
        drop(db);
        writer(&path, existing_mode())?.execute_batch(damage)?;
        assert!(matches!(
            writer(&path, existing_mode()),
            Err(StoreError::UnsupportedFormat)
        ));
    }
    Ok(())
}

#[test]
fn migrating_a_paused_v8_recheck_preserves_the_exact_source_without_crediting_a_new_piece()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v8_rechecking(&path)?;
    let task_id = TaskId::new((11 << 32) | 42).expect("task");
    for _ in 0..2 {
        let store = SqliteStore::open(&path, existing_mode(), FixedClock)?;
        let task = store
            .read(|db| projection::task(db, task_id))?
            .expect("task");
        assert_eq!(task.desired(), Desired::Paused);
        assert_eq!(task.control_version().get(), 3);
        assert_eq!(task.revision().get(), 12);
        assert!(task.rechecking());
        assert_eq!(task.checkpoint_serial(), None);
        assert_eq!(store.checkpoint(store.history, &task), Ok(None));
        let saved = store.candidates(store.history, &task).expect("v8 source");
        assert_eq!(saved.binding().attempt.execution.id.get(), task_id.get());
        assert_eq!(saved.serial().get(), 1);
        assert_eq!(saved.verified(), [false, true]);
        assert_eq!(
            store.baseline(store.history, &task),
            Ok(Some(saved.stats().clone()))
        );
        store.writer.transact(|db| {
            assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
            assert!(
                db.prepare(
                    "SELECT 1 FROM attempts JOIN restarts USING(execution_id)
                  WHERE restart_intent='paused' AND checkpoint_execution IS NULL"
                )?
                .exists([])?
            );
            db.execute("DELETE FROM events", [])?;
            Ok(())
        })?;
        store.close()?;
    }
    assert!(dir.path().join("state.db.before-v8.bak").is_file());
    assert!(!dir.path().join("state.db.before-v8-2.bak").exists());
    Ok(())
}

#[test]
fn migration_rolls_back_both_new_columns_and_keeps_the_untouched_v8_backup() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    let backup = dir.path().join("state.db.before-v8.bak");
    fixtures::v8_rechecking(&path)?.execute_batch(
        "CREATE TRIGGER immutable_restart_intent BEFORE DELETE ON attempts
         BEGIN SELECT RAISE(ABORT,'fixture'); END;",
    )?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    for source in [&path, &backup] {
        let db = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
            8
        );
        assert!(!db.prepare("SELECT 1 FROM pragma_table_info('restarts') WHERE name='checkpoint_execution'
                     UNION ALL SELECT 1 FROM pragma_table_info('attempts') WHERE name='restart_intent'
                     UNION ALL SELECT 1 FROM sqlite_schema WHERE name='restart_sources'")?.exists([])?);
        assert!(db.prepare("SELECT 1 FROM restarts r JOIN checkpoints c ON c.execution_id=r.origin AND c.serial=r.serial")?.exists([])?);
    }
    let copy = std::fs::read(&backup)?;
    Connection::open(&path)?.execute_batch("DROP TRIGGER immutable_restart_intent")?;
    writer(&path, existing_mode())?;
    writer(&path, existing_mode())?;
    assert_eq!(std::fs::read(&backup)?, copy);
    Ok(())
}

#[test]
fn a_v8_restart_without_a_real_checkpoint_is_not_treated_as_an_interrupted_recheck() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v8_rechecking(&path)?.execute_batch("DELETE FROM checkpoints")?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Corrupt)
    ));
    assert!(!dir.path().join("state.db.before-v8.bak").exists());
    Ok(())
}
