//! Guard the singleton against malformed writes and detect latent damage at every entry.

use super::*;
use rusqlite::{Connection, config::DbConfig};

#[test]
fn key_guards_reject_replacement_or_publication_without_the_reserved_version() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let store = SqliteStore::create(&path, Time)?;
    let db = Connection::open(&path)?;
    for sql in [
        "INSERT OR REPLACE INTO source_keys SELECT * FROM source_keys",
        "DELETE FROM source_keys",
        "UPDATE source_keys SET active_version=1,digest=zeroblob(32)",
        "UPDATE source_keys SET pending_version=0,digest=zeroblob(32)",
        "UPDATE source_keys SET pending_version=-1,digest=zeroblob(32)",
    ] {
        assert_eq!(
            db.execute_batch(sql).expect_err(sql).sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation)
        );
    }
    let first = store.reserve_key().expect("first");
    assert_eq!(store.publish_key(first), Ok(()));
    let next = store.reserve_key().expect("next");
    for sql in [
        "UPDATE source_keys SET active_version=NULL,digest=zeroblob(32)",
        "UPDATE source_keys SET pending_version=active_version,digest=zeroblob(32)",
        "UPDATE source_keys SET pending_version=NULL,digest=zeroblob(32)",
        "UPDATE source_keys SET active_version=pending_version,digest=zeroblob(32)",
    ] {
        assert_eq!(
            db.execute_batch(sql).expect_err(sql).sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation)
        );
    }
    db.execute_batch(
        "CREATE TRIGGER skip_key BEFORE UPDATE ON source_keys BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    assert_eq!(store.publish_key(next), Err(StoreFailure::Corrupt));
    assert!(matches!(store.reserve_key(), Err(StoreFailure::Corrupt)));
    assert_eq!(store.active_key(), Ok(Some(first.key_version())));
    db.execute_batch("DROP TRIGGER skip_key")?;
    assert_eq!(store.publish_key(next), Ok(()));
    store.close()
}

#[test]
fn a_trigger_that_invents_a_new_reservation_cannot_return_success() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let store = SqliteStore::create(&path, Time)?;
    let next = store.reserve_key().expect("pending");
    let db = Connection::open(&path)?;
    db.execute_batch(
        "CREATE TRIGGER replace_key AFTER UPDATE ON source_keys
         WHEN NEW.pending_version IS NULL BEGIN
         UPDATE source_keys SET pending_version=CASE NEW.active_version WHEN 1 THEN 2 ELSE 1 END,
          digest=zeroblob(32);
         END;",
    )?;
    assert_eq!(store.publish_key(next), Err(StoreFailure::Corrupt));
    assert_eq!(store.active_key(), Ok(None));
    db.execute_batch("DROP TRIGGER replace_key")?;
    assert_eq!(store.publish_key(next), Ok(()));
    store.close()
}

#[test]
fn damage_to_a_backup_never_displaces_a_live_key() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("active.db");
    let copy = dir.path().join("copy.db");
    let store = SqliteStore::create(&path, Time)?;
    let first = store.reserve_key().expect("first");
    assert_eq!(store.publish_key(first), Ok(()));
    store.backup(&copy)?;
    let second = store.reserve_key().expect("second");
    assert_eq!(store.publish_key(second), Ok(()));
    let history = store.history();
    store.close()?;
    let db = Connection::open(&copy)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
    db.execute_batch("UPDATE source_keys SET active_version=NULL")?;
    drop(db);
    assert!(matches!(
        SqliteStore::restore(&path, &copy, None, Time),
        Err(StoreError::Corrupt)
    ));
    let active = SqliteStore::open(&path, None, Time)?;
    assert_eq!(active.history(), history);
    assert_eq!(active.active_key(), Ok(Some(second.key_version())));
    active.close()
}

#[test]
fn an_envelope_without_its_header_cannot_authorize_provisioning() -> Result<()> {
    for table in ["network_sources", "metadata_sources"] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("active.db");
        let store = SqliteStore::create(&path, Time)?;
        let first = store.reserve_key().expect("original");
        let db = Connection::open(&path)?;
        db.execute_batch(&format!(
            "PRAGMA foreign_keys=OFF;
             INSERT INTO {table} VALUES(1,1,'tracker',0,X'01');"
        ))?;
        assert_eq!(
            store.publish_key(first),
            Err(StoreFailure::Corrupt),
            "{table}"
        );
        assert!(
            matches!(store.reserve_key(), Err(StoreFailure::Corrupt)),
            "{table}"
        );
        assert_eq!(store.active_key(), Ok(None));
        store.close()?;
    }
    Ok(())
}

#[test]
fn broken_key_state_is_not_a_fresh_profile_or_a_pending_rotation() -> Result<()> {
    for sql in [
        "DELETE FROM source_keys",
        "UPDATE source_keys SET active_version=0",
        "UPDATE source_keys SET pending_version=active_version",
        "UPDATE source_keys SET active_version=NULL",
        "UPDATE source_keys SET pending_version=NULL",
        "UPDATE source_keys SET digest=zeroblob(32)",
        "UPDATE source_keys SET digest=zeroblob(31)",
        "UPDATE source_keys SET singleton=2",
        "UPDATE source_keys SET store_epoch=2",
    ] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("active.db");
        let store = SqliteStore::create(&path, Time)?;
        let first = store.reserve_key().expect("first");
        assert_eq!(store.publish_key(first), Ok(()));
        let next = store.reserve_key().expect("next");
        let db = Connection::open(&path)?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
        db.execute_batch("PRAGMA foreign_keys=OFF; PRAGMA ignore_check_constraints=ON")?;
        db.execute_batch(sql)?;
        drop(db);
        assert_eq!(store.active_key(), Err(StoreFailure::Corrupt), "{sql}");
        assert!(
            matches!(store.reserve_key(), Err(StoreFailure::Corrupt)),
            "{sql}"
        );
        assert_eq!(store.publish_key(next), Err(StoreFailure::Corrupt), "{sql}");
        store.close()?;
        assert!(
            matches!(
                SqliteStore::open(&path, None, Time),
                Err(StoreError::Corrupt)
            ),
            "{sql}"
        );
    }
    Ok(())
}
