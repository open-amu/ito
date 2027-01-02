//! Upgrades must preserve existing data and leave a usable backup even on failure.

mod intent;
mod inventory;
mod legacy_stops;
mod ownership;
mod stop_pages;
mod v10;
mod v11;
mod v12;
mod v13;
mod v14;
mod v15;
mod v16;
mod v6;
mod v7;
mod v8;
mod v9;
#[cfg(windows)]
mod windows;

use rusqlite::Connection;

use super::{existing_mode, fixtures};
use crate::open::schema::CURRENT;
use crate::open::writer;
use crate::{Result, StoreError};

#[test]
fn upgrade_preserves_v1_data_and_takes_a_consistent_backup_first() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v1_request_window(&path)?;
    let db = writer(&path, existing_mode())?;
    let copy = Connection::open(dir.path().join("state.db.before-v1.bak"))?;
    for (conn, expected) in [(&copy, 1), (&db, CURRENT)] {
        let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, expected);
        let window: i64 = conn.query_row(
            "SELECT window_id FROM request_windows WHERE principal_id = 3 AND store_epoch = 11",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(window, 19);
    }
    Ok(())
}

#[test]
fn a_failed_migration_rolls_back_ddl_and_allows_retry_without_overwriting_the_backup() -> Result<()>
{
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v1_request_window(&path)?;
    // Collide with the second v2 statement to interrupt an actual migration.
    Connection::open(&path)?.execute_batch("CREATE TABLE writer_build(sentinel INTEGER)")?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    let backup = dir.path().join("state.db.before-v1.bak");
    let bytes = std::fs::read(&backup)?;
    {
        let db = Connection::open(&path)?;
        let version: i32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 1);
        assert!(
            !db.prepare("SELECT 1 FROM sqlite_schema WHERE name = 'store_epochs'")?
                .exists([])?
        );
        db.execute_batch("DROP TABLE writer_build")?;
    }
    drop(writer(&path, existing_mode())?);
    assert_eq!(std::fs::read(&backup)?, bytes);
    assert!(dir.path().join("state.db.before-v1-2.bak").is_file());
    Ok(())
}

#[test]
fn v2_historical_freeze_survives_pruning_without_relabeling_current_conflicts() -> Result<()> {
    use ito_domain::TaskId;

    for pruned_through in [0, 7] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("state.db");
        fixtures::v2_writer_history(&path)?
            .execute("DELETE FROM events WHERE seq<=?1", [pruned_through])?;
        let db = writer(&path, existing_mode())?;
        let id = TaskId::new(1).expect("task");
        let task = crate::projection::task(&db, id)?.expect("migrated task");
        assert_eq!(task.revision().get(), 9);
        assert_eq!(task.writers().historical().len(), 1);
        assert_eq!(task.writers().quarantined().len(), 2);
        let versions: (u32, u32) = db.query_row(
            "SELECT count(*) FILTER (WHERE o.kind='create' AND a.dispatch_control_version=1),
                    count(*) FILTER (WHERE o.kind='stop' AND a.dispatch_control_version IS NULL)
             FROM attempts a JOIN outbox o USING(effect_id)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(versions, (3, 1));
        let mut events = db.prepare("SELECT seq, kind, frozen FROM events ORDER BY seq")?;
        let mut rows = events.query([])?;
        for (seq, kind, frozen) in [
            (1, "create", false),
            (2, "create", false),
            (3, "dispatch", false),
            (4, "uncertain", false),
            (5, "not_applied", false),
            (6, "dispatch", false),
            (7, "historical_writer", true),
            (8, "bound", true),
            (9, "dispatch", false),
            (10, "quarantine", true),
            (11, "remove", true),
        ] {
            if seq > pruned_through {
                let row = rows.next()?.expect("retained event");
                assert_eq!(row.get::<_, i64>(0)?, seq);
                assert_eq!(row.get::<_, String>(1)?, kind, "event {seq}");
                assert_eq!(
                    row.get::<_, bool>(2)?,
                    frozen,
                    "event {seq}, pruned through {pruned_through}"
                );
            }
        }
        assert!(rows.next()?.is_none());
    }
    Ok(())
}

#[test]
fn upgrading_repairs_a_lookup_suspended_before_timeout_only() -> Result<()> {
    for early in [false, true] {
        let dir = crate::fixture::tempdir()?;
        let path = dir.path().join("state.db");
        {
            let db = fixtures::v2_writer_history(&path)?;
            db.execute_batch(
                "UPDATE tasks SET desired='removed',control_version=2,revision=4,updated_seq=13 WHERE task_id=2;
                 UPDATE attempts SET was_uncertain=1 WHERE execution_id=2;
                 UPDATE outbox SET state='uncertain' WHERE execution_id=2;
                 INSERT INTO inventories VALUES (2,1,'suspended',3,1,0);
                 UPDATE event_cursor SET high_water=13;"
            )?;
            db.execute_batch(if early {
                "INSERT INTO events VALUES (12,2,3,2,'remove','removed','dispatching'),
                                           (13,2,4,2,'uncertain','removed','uncertain');"
            } else {
                "INSERT INTO events VALUES (12,2,3,1,'uncertain','run','uncertain'),
                                           (13,2,4,2,'remove','removed','uncertain');"
            })?;
        }
        let db = writer(&path, existing_mode())?;
        let state: (String, u64, u64) = db.query_row(
            "SELECT status,revision,lease FROM inventories WHERE execution_id=2",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let expected = if early {
            ("pending", 4)
        } else {
            ("suspended", 3)
        };
        assert_eq!(state, (expected.0.to_owned(), expected.1, 1));
    }
    Ok(())
}

#[test]
fn upgrading_v3_preserves_pending_identities_and_the_high_water_mark() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("state.db");
    fixtures::v3_pending_reservation(&path)?;
    let db = writer(&path, existing_mode())?;
    let copy = Connection::open(dir.path().join("state.db.before-v3.bak"))?;
    for (conn, version) in [(&copy, 3), (&db, CURRENT)] {
        let actual: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(actual, version);
        let values: (u64, u64, u64) = conn.query_row(
            "SELECT s.store_epoch, s.serial, r.identity
             FROM identity_sequence s, identity_reservations r
             WHERE r.principal_id=3 AND r.request_id=4 AND r.window_id=19 AND r.expires_at=200",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(values, (11, 42, (11 << 32) | 23));
        let added: u32 = conn.query_row(
            "SELECT count(*) FROM sqlite_schema
             WHERE name IN ('reservation_limits','reservation_principal_expiry','reservation_output')",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(added, if version >= 4 { 3 } else { 0 });
    }
    Ok(())
}
