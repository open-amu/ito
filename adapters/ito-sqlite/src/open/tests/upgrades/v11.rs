//! A missing host in an older store must never manufacture a session exit.

use super::{CURRENT, existing_mode, fixtures, writer};
use crate::{Result, StoreError, open::tests::create_mode};
use rusqlite::{Connection, OpenFlags};

fn assert_no_exits(db: &Connection) -> Result<()> {
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
        CURRENT
    );
    assert!(!db.prepare("SELECT 1 FROM session_exits")?.exists([])?);
    assert!(!db.prepare("SELECT 1 FROM create_exits")?.exists([])?);
    Ok(())
}

#[test]
fn new_and_upgraded_stores_reopen_without_inferred_session_exits() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("fresh.db");
    assert_no_exits(&writer(&path, create_mode())?)?;
    assert_no_exits(&writer(&path, existing_mode())?)?;
    for (version, fixture) in (1..=12).zip([
        fixtures::v1_request_window,
        fixtures::v2_writer_history,
        fixtures::v3_pending_reservation,
        fixtures::v4_accepted_creation,
        fixtures::v5_stop_children,
        fixtures::v6_partial_stop,
        fixtures::v7_paused_selection,
        fixtures::v8_rechecking,
        fixtures::v9_completed,
        fixtures::v10_clean_profile,
        fixtures::v11_unclean_profile,
        fixtures::v12_uncertain_create,
    ]) {
        let path = dir.path().join(format!("legacy-{version}"));
        let previous = fixture(&path)?;
        assert_eq!(
            previous.query_row("PRAGMA user_version", [], |r| r.get::<_, usize>(0))?,
            version
        );
        drop(previous);
        assert_no_exits(&writer(&path, existing_mode())?)?;
        assert_no_exits(&writer(&path, existing_mode())?)?;
    }
    Ok(())
}

#[test]
fn a_failed_exit_upgrade_keeps_the_v11_binding_and_backup_for_retry() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let backup = dir.path().join("profile.db.before-v11.bak");
    fixtures::v11_unclean_profile(&path)?.execute_batch(
        "CREATE TRIGGER guard_session_exit BEFORE DELETE ON attempts
         BEGIN SELECT RAISE(ABORT,'fixture'); END;",
    )?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    for input in [&path, &backup] {
        let db = Connection::open_with_flags(input, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
            11
        );
        assert!(
            !db.prepare(
                "SELECT 1 FROM sqlite_schema WHERE name IN ('session_exits','session_exit_history')"
            )?
            .exists([])?
        );
        assert_original_writer(&db)?;
    }
    let bytes = std::fs::read(&backup)?;
    Connection::open(&path)?.execute_batch("DROP TRIGGER guard_session_exit")?;
    assert_no_exits(&writer(&path, existing_mode())?)?;
    assert_original_writer(&writer(&path, existing_mode())?)?;
    assert_eq!(std::fs::read(&backup)?, bytes);
    Ok(())
}

fn assert_original_writer(db: &Connection) -> Result<()> {
    assert!(
        db.prepare(
            "SELECT 1 FROM bindings b JOIN claims c USING(execution_id)
             WHERE b.binding_id=18 AND b.active=1 AND b.instance_epoch=7
               AND (SELECT count(*) FROM checkpoints)=2
               AND (SELECT count(*) FROM restart_links)=1
               AND EXISTS (SELECT 1 FROM shutdown_marker WHERE clean=0 AND high_water=14)"
        )?
        .exists([])?
    );
    Ok(())
}

#[test]
fn reopening_requires_the_exit_table_and_its_history_guards() -> Result<()> {
    for damage in [
        "DROP TABLE session_exits",
        "DROP VIEW session_exit_history",
        "DROP VIEW restart_links",
        "DROP TRIGGER preserve_session_exit",
        "DROP TRIGGER protect_session_exit_update",
        "DROP TRIGGER protect_session_exit_delete",
        "DROP TRIGGER guard_session_exit",
        "DROP TABLE create_exits",
        "DROP VIEW create_exit_history",
        "DROP VIEW committed_create_exits",
        "DROP TRIGGER preserve_create_exit",
        "DROP TRIGGER protect_create_exit_update",
        "DROP TRIGGER protect_create_exit_delete",
        "DROP TRIGGER guard_create_exit",
    ] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("profile.db");
        writer(&path, create_mode())?.execute_batch(damage)?;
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
fn only_the_exact_writer_can_be_retired_and_the_exit_cannot_be_replaced() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v11_unclean_profile(&path)?;
    let mut db = writer(&path, existing_mode())?;
    let tx = db.transaction()?;
    tx.execute_batch(
        "UPDATE tasks SET desired='removed';
         INSERT INTO outbox(execution_id,kind,state,binding_id)
           SELECT execution_id,'stop','ready',binding_id FROM bindings WHERE binding_id=18;",
    )?;
    for values in [
        "17,11,8,'release'",
        "18,11,7,'release'",
        "18,10,8,'release'",
        "18,11,8,'restart'",
    ] {
        assert!(
            tx.execute_batch(&format!(
                "INSERT INTO session_exits VALUES ((11 << 32) | 43,{values})"
            ))
            .is_err(),
            "{values}"
        );
    }
    assert_no_exits(&tx)?;
    tx.execute_batch("INSERT INTO session_exits VALUES ((11 << 32) | 43,18,11,8,'release')")?;
    for change in [
        "UPDATE session_exits SET successor_epoch=9",
        "DELETE FROM session_exits",
        "INSERT OR REPLACE INTO session_exits VALUES ((11 << 32) | 43,18,11,9,'release')",
    ] {
        assert!(tx.execute_batch(change).is_err(), "{change}");
    }
    assert!(
        tx.prepare("SELECT 1 FROM session_exits WHERE binding_id=18 AND successor_epoch=8")?
            .exists([])?
    );
    tx.rollback()?;
    assert_original_writer(&db)?;
    assert_no_exits(&db)
}

#[test]
fn reopening_rejects_a_retired_writer_without_a_drain_or_session_exit() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v11_unclean_profile(&path)?;
    let db = writer(&path, existing_mode())?;
    assert_eq!(
        db.execute("UPDATE bindings SET active=0 WHERE binding_id=18", [])?,
        1
    );
    drop(db);
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}
