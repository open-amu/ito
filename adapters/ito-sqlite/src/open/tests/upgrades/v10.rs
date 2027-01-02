//! Neither a completed download nor a clean shutdown can grant network
//! access during a format upgrade. An interrupted upgrade must be retryable.

use super::{CURRENT, existing_mode, fixtures, writer};
use crate::{Result, StoreError, open::tests::create_mode};
use rusqlite::{Connection, OpenFlags};

fn assert_closed(db: &Connection) -> Result<()> {
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
        CURRENT
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM network_policy
         WHERE singleton=1 AND store_epoch=11 AND network_version=1 AND capabilities=0
           AND connection_limit IS NULL AND download_limit IS NULL AND upload_limit IS NULL
           AND metered=0 AND low_battery=0 AND paused=0 AND switching=0",
            [],
            |r| r.get::<_, u32>(0)
        )?,
        1
    );
    assert!(
        db.prepare(
            "SELECT 1 FROM network_frontier
             WHERE store_epoch=11 AND network_version=1 AND last_issued IS NULL AND published IS NULL
               AND settled=NOT EXISTS(SELECT 1 FROM bindings WHERE active=1)
               AND NOT EXISTS(SELECT 1 FROM network_sessions)
               AND NOT EXISTS(SELECT 1 FROM network_source_sets)
               AND NOT EXISTS(SELECT 1 FROM network_sources)"
        )?.exists([])?
    );
    Ok(())
}

#[test]
fn new_and_upgraded_profiles_start_closed_and_reopen_with_the_same_policy() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("fresh.db");
    assert_closed(&writer(&path, create_mode())?)?;
    assert_closed(&writer(&path, existing_mode())?)?;
    for (schema_version, fixture) in (1..=10).zip([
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
    ]) {
        let path = dir.path().join(format!("legacy-{schema_version}"));
        let previous = fixture(&path)?;
        assert_eq!(
            previous.query_row("PRAGMA user_version", [], |r| r.get::<_, usize>(0))?,
            schema_version
        );
        drop(previous);
        assert_closed(&writer(&path, existing_mode())?)?;
        assert_closed(&writer(&path, existing_mode())?)?;
    }
    Ok(())
}

#[test]
fn a_failed_network_upgrade_preserves_the_v10_backup_and_the_clean_watermark() -> Result<()> {
    for conflict in [
        "guard_network_policy",
        "guard_network_publication",
        "guard_network_source_set",
    ] {
        assert_rollback(conflict)?;
    }
    Ok(())
}

fn assert_rollback(conflict: &str) -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let backup = dir.path().join("profile.db.before-v10.bak");
    fixtures::v10_clean_profile(&path)?.execute_batch(&format!(
        "CREATE TRIGGER {conflict} BEFORE DELETE ON attempts
         BEGIN SELECT RAISE(ABORT,'fixture'); END;",
    ))?;
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    for input in [&path, &backup] {
        let db = Connection::open_with_flags(input, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
            10
        );
        assert!(
            !db.prepare(
                "SELECT 1 FROM sqlite_schema WHERE name IN ('network_policy','network_publication',
                'network_sessions','network_source_sets','network_sources')"
            )?
            .exists([])?
        );
        assert!(
            db.prepare("SELECT 1 FROM shutdown_marker WHERE clean=1 AND high_water=14")?
                .exists([])?
        );
    }
    let preserved = std::fs::read(&backup)?;
    Connection::open(&path)?.execute_batch(&format!("DROP TRIGGER {conflict}"))?;
    assert_closed(&writer(&path, existing_mode())?)?;
    let reopened = writer(&path, existing_mode())?;
    assert_closed(&reopened)?;
    assert!(
        reopened
            .prepare(
                "SELECT 1 FROM shutdown_marker s JOIN event_cursor e USING(singleton)
         WHERE s.clean=1 AND s.high_water=e.high_water AND e.high_water=14
           AND (SELECT count(*) FROM checkpoints)=2"
            )?
            .exists([])?
    );
    assert_eq!(std::fs::read(&backup)?, preserved);
    Ok(())
}

#[test]
fn the_network_table_and_all_guards_are_required_on_reopen() -> Result<()> {
    for damage in [
        "DROP TABLE network_policy",
        "DROP TRIGGER guard_network_policy",
        "DROP TRIGGER protect_network_policy",
        "DROP TRIGGER preserve_network_policy",
        "DROP TRIGGER issue_network_session",
        "DROP TRIGGER issue_session_budget",
        "DROP TRIGGER advance_session_grant",
        "DROP TRIGGER guard_tracker_budget",
        "DROP TRIGGER guard_session_shares",
        "DROP TRIGGER withdraw_network_proofs",
        "DROP TRIGGER retire_network_session",
        "DROP TRIGGER guard_network_publication",
        "DROP INDEX network_order",
        "DROP INDEX network_preparation",
        "DROP VIEW network_waiting",
        "DROP VIEW network_proofs",
        "DROP VIEW network_history",
        "DROP VIEW network_frontier",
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
