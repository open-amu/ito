//! A completion is meaningful only on the selection that supplied the
//! observation. A handoff and a damaged label must not create a new one.

use super::{CURRENT, Result, existing_mode, fixtures};
use crate::{
    StoreError,
    open::{tests::create_mode, writer},
};

#[test]
fn fresh_databases_require_the_completion_guards_on_reopen() -> Result<()> {
    for damage in [
        "DROP VIEW invalid_completions",
        "DROP VIEW conflicting_completions",
        "DROP TRIGGER guard_completion",
        "DROP TRIGGER guard_completion_event_with_settings",
        "DROP TRIGGER protect_completion_event_with_settings",
    ] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("state.db");
        let db = writer(&path, create_mode())?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0))?,
            CURRENT
        );
        drop(db);
        writer(&path, existing_mode())?.execute_batch(damage)?;
        assert!(
            matches!(
                writer(&path, existing_mode()),
                Err(StoreError::UnsupportedFormat)
            ),
            "{damage}"
        );
    }
    Ok(())
}

#[test]
fn unknown_labels_and_a_completion_for_another_seal_are_refused() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v14_checkpoints(&path)?;
    let db = writer(&path, existing_mode())?;
    for damage in [
        "UPDATE tasks SET completion='invalid',completion_version=1,verified_bytes=1,wanted_bytes=1 WHERE output_id=6",
        "UPDATE tasks SET completion='incomplete' WHERE output_id=6",
        "UPDATE tasks SET completion_version=1 WHERE output_id=6",
        "UPDATE tasks SET completion='all_verified',completion_version=2,verified_bytes=1,wanted_bytes=1 WHERE output_id=3",
        "UPDATE tasks SET completion='wanted_only',verified_bytes=1,wanted_bytes=1 WHERE output_id=5",
        "UPDATE tasks SET completion='incomplete',completion_version=1,verified_bytes=0,wanted_bytes=1 WHERE output_id=7",
        "UPDATE events SET completion='incomplete',verified_bytes=0,wanted_bytes=1 WHERE seq=36",
    ] {
        assert!(db.execute(damage, []).is_err(), "{damage}");
    }
    // A valid spelling can still disagree with the retained head event.
    let guard: String = db.query_row(
        "SELECT sql FROM sqlite_schema WHERE name='guard_completion'",
        [],
        |row| row.get(0),
    )?;
    db.execute_batch(
        "DROP TRIGGER guard_completion;
         UPDATE tasks SET completion='incomplete',completion_version=1,
                          verified_bytes=16384,wanted_bytes=32768 WHERE output_id=6;",
    )?;
    db.execute_batch(&guard)?;
    drop(db);
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}

#[test]
fn a_failed_completion_migration_rolls_back_all_columns_and_allows_retry() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    let backup = dir.path().join("state.db.before-v14.bak");
    fixtures::v14_checkpoints(&path)?.execute_batch(
        "CREATE TRIGGER guard_completion_event BEFORE DELETE ON attempts
         BEGIN SELECT RAISE(ABORT,'fixture'); END;",
    )?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    let bytes = std::fs::read(&backup)?;
    for input in [&path, &backup] {
        // The system temporary directory may itself be a symlink.
        let db = crate::open::file::read_only(&input.canonicalize()?)?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0))?,
            14
        );
        assert!(!db.prepare(
            "SELECT 1 FROM pragma_table_info('tasks') WHERE name IN ('completion','completion_version','verified_bytes','wanted_bytes')
             UNION ALL SELECT 1 FROM pragma_table_info('events') WHERE name IN ('completion','verified_bytes','wanted_bytes')")?.exists([])?);
    }
    rusqlite::Connection::open(&path)?.execute_batch("DROP TRIGGER guard_completion_event")?;
    writer(&path, existing_mode())?;
    assert_eq!(std::fs::read(backup)?, bytes);
    Ok(())
}
