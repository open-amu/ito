//! Validate stored batches with and without the write guards in place.

use super::*;
use rusqlite::{Connection, ErrorCode, config::DbConfig};

#[test]
fn edits_are_immutable_outside_their_own_acceptance() -> Result<()> {
    let (dir, store, scope, owner) = create(true)?;
    edit(&store, scope, owner.task, Some(sealed(owner, 2)))?;
    let db = Connection::open(dir.path().join("edits.db"))?;
    for sql in [
        "INSERT OR REPLACE INTO tracker_sources SELECT * FROM tracker_sources",
        "INSERT INTO tracker_sources SELECT task_id,control_version,2,kind,tier,digest,ciphertext FROM tracker_sources",
        "UPDATE tracker_sources SET tier=2",
        "DELETE FROM tracker_sources",
        "DELETE FROM task_edits",
        "INSERT OR REPLACE INTO task_edits SELECT * FROM task_edits",
    ] {
        assert_eq!(
            db.execute(sql, []).expect_err("guard").sqlite_error_code(),
            Some(ErrorCode::ConstraintViolation),
            "{sql}"
        );
    }
    db.execute_batch(
        "CREATE TRIGGER lost_envelope BEFORE INSERT ON tracker_sources BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    assert!(matches!(
        edit(&store, scope, owner.task, Some(sealed(owner, 3))),
        Err(StoreError::Corrupt)
    ));
    db.execute_batch("DROP TRIGGER lost_envelope;")?;
    assert_eq!(
        store.load_sources(scope, owner.task),
        Ok(Some(sealed(owner, 2)))
    );
    edit(&store, scope, owner.task, Some(sealed(owner, 3)))?;
    store.close()
}

#[test]
fn a_damaged_or_missing_replacement_is_never_read_as_the_original() -> Result<()> {
    let (dir, store, scope, owner) = create(true)?;
    edit(&store, scope, owner.task, Some(sealed(owner, 2)))?;
    edit(&store, scope, owner.task, Some(sealed(owner, 3)))?;
    store.close()?;
    let db = Connection::open(dir.path().join("edits.db"))?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
    db.pragma_update(None, "foreign_keys", "OFF")?;
    sources::validate_edits(&db)?;
    for sql in [
        "UPDATE tracker_sources SET ciphertext=zeroblob(length(ciphertext))",
        "UPDATE tracker_sources SET digest=zeroblob(32)",
        "UPDATE tracker_sources SET tier=2",
        "UPDATE tracker_sources SET ordinal=2",
        "UPDATE tracker_sources SET task_id=99",
        "UPDATE tracker_sources SET control_version=2",
        "DELETE FROM tracker_sources",
        "UPDATE task_edits SET digest=zeroblob(32) WHERE control_version=3",
        "DELETE FROM task_edits WHERE control_version=3",
        "DELETE FROM receipts WHERE control_version=3",
    ] {
        db.execute_batch("SAVEPOINT damage")?;
        assert_eq!(db.execute(sql, [])?, 1, "{sql}");
        assert!(
            matches!(sources::validate_edits(&db), Err(StoreError::Corrupt)),
            "{sql}"
        );
        assert!(
            matches!(
                super::super::load(&db, owner.task),
                Err(StoreError::Corrupt)
            ),
            "{sql}"
        );
        db.execute_batch("ROLLBACK TO damage; RELEASE damage;")?;
    }
    Ok(())
}

#[test]
fn closing_the_connection_before_the_event_preserves_the_previous_batch() -> Result<()> {
    let (dir, store, scope, owner) = create(true)?;
    edit(&store, scope, owner.task, Some(sealed(owner, 2)))?;
    store.close()?;
    let path = dir.path().join("edits.db");
    let db = Connection::open(&path)?;
    db.execute_batch("BEGIN IMMEDIATE")?;
    let next = sealed(owner, 3);
    let receipt = prepare(&db, scope, owner.task, Some(&next))?;
    let event = "INSERT INTO events(seq,task_id,revision,control_version,kind,desired,creation,frozen,setting_digest)
          VALUES (3,?1,3,3,'configure_task','run','ready',0,zeroblob(32))";
    assert_eq!(
        db.execute(event, [owner.task.get()])
            .expect_err("missing attachments")
            .sqlite_error_code(),
        Some(ErrorCode::ConstraintViolation)
    );
    sources::edit_trackers(&db, scope, receipt, Some(&next))?;
    assert_eq!(super::super::load(&db, owner.task)?, Some(next));
    drop(db);
    let store = SqliteStore::open(&path, None, Time)?;
    assert_eq!(
        store.load_sources(scope, owner.task),
        Ok(Some(sealed(owner, 2)))
    );
    edit(&store, scope, owner.task, Some(sealed(owner, 3)))?;
    store.close()
}

#[test]
fn startup_refuses_a_damaged_envelope_and_a_missing_clear_marker() -> Result<()> {
    for clear in [false, true] {
        let (dir, store, scope, owner) = create(true)?;
        edit(
            &store,
            scope,
            owner.task,
            (!clear).then(|| sealed(owner, 2)),
        )?;
        store.close()?;
        let path = dir.path().join("edits.db");
        let db = Connection::open(&path)?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
        let damage = if clear {
            "DELETE FROM task_edits"
        } else {
            "UPDATE tracker_sources SET ciphertext=zeroblob(length(ciphertext))"
        };
        assert_eq!(db.execute(damage, [])?, 1);
        drop(db);
        assert!(
            matches!(
                SqliteStore::open(&path, None, Time),
                Err(StoreError::Corrupt)
            ),
            "{damage}"
        );
    }
    Ok(())
}
