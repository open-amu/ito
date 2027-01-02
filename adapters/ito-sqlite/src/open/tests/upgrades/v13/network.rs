//! A historical grant keeps its original divisor. A failed migration must
//! also put back the old policy guard, including in the saved backup.

use super::{Result, existing_mode, fixtures, writer};
use crate::StoreError;
use rusqlite::{Connection, OpenFlags};

const NETWORK: &str = include_str!("../../fixtures/v13_network.sql");

#[test]
fn an_invalid_legacy_rate_cannot_become_an_unlimited_permission_on_upgrade() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("invalid.db");
    let db = fixtures::v13_released_create(&path)?;
    db.execute_batch("PRAGMA ignore_check_constraints=ON")?;
    db.execute_batch(&NETWORK.replace("65536", "4294967295"))?;
    drop(db);
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Corrupt)
    ));
    assert!(!path.with_file_name("invalid.db.before-v13.bak").exists());
    Ok(())
}

#[test]
fn old_ipv6_decisions_survive_upgrade_but_a_direct_grant_in_the_old_format_is_corrupt() -> Result<()>
{
    let dir = crate::fixture::tempdir()?;
    let input = include_str!("../../fixtures/v13_ipv6.sql");
    let path = dir.path().join("prior.db");
    fixtures::v13_released_create(&path)?.execute_batch(input)?;
    for _ in 0..2 {
        let db = writer(&path, existing_mode())?;
        let count: u32 = db.query_row(
            "SELECT count(*) FROM network_sessions WHERE capabilities=8193 AND target_mask=1
                AND session_mask=0 AND decision=X'000101010101010101010101010f01'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(count, 2);
    }
    let damaged = dir.path().join("corrupt.db");
    let changed = input.replace("0f01',1,1,'prepare'", "0001',8193,1,'prepare'");
    fixtures::v13_released_create(&damaged)?.execute_batch(&changed)?;
    assert!(matches!(
        writer(&damaged, existing_mode()),
        Err(StoreError::Corrupt)
    ));
    assert!(!dir.path().join("corrupt.db.before-v13.bak").exists());
    Ok(())
}

#[test]
fn existing_network_policy_and_both_send_slots_reopen_with_one_full_share() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    fixtures::v13_released_create(&path)?.execute_batch(NETWORK)?;
    for _ in 0..2 {
        let db = writer(&path, existing_mode())?;
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM network_sessions n JOIN network_policy p
                 USING(store_epoch,network_version,budget_shares,connection_limit,download_limit,upload_limit)
                 WHERE n.budget_shares=1 AND n.network_version=2 AND n.sequence=1
                   AND n.connection_limit=8 AND n.download_limit=65536 AND n.upload_limit=8192",
                [],
                |row| row.get::<_, u32>(0)
            )?,
            2
        );
    }
    Ok(())
}

#[test]
fn failed_budget_upgrade_preserves_the_v13_backup_and_retries_with_the_same_send() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let backup = dir.path().join("profile.db.before-v13.bak");
    let db = fixtures::v13_released_create(&path)?;
    db.execute_batch(NETWORK)?;
    db.execute_batch(
        "CREATE TRIGGER guard_session_shares BEFORE DELETE ON attempts
         BEGIN SELECT RAISE(ABORT,'fixture'); END;",
    )?;
    drop(db);
    assert!(matches!(
        writer(&path, existing_mode()),
        Err(StoreError::Database(_))
    ));
    for input in [&path, &backup] {
        let db = Connection::open_with_flags(input, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |row| row.get::<_, i32>(0))?,
            13
        );
        assert!(db.prepare(
            "SELECT 1 FROM sqlite_schema WHERE name='guard_network_policy'
             AND sql NOT LIKE '%budget_shares%'
             AND NOT EXISTS(SELECT 1 FROM pragma_table_info('network_sessions') WHERE name='budget_shares')"
        )?.exists([])?);
    }
    let bytes = std::fs::read(&backup)?;
    Connection::open(&path)?.execute_batch("DROP TRIGGER guard_session_shares")?;
    let db = writer(&path, existing_mode())?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM network_sessions WHERE budget_shares=1 AND sequence=1",
            [],
            |row| row.get::<_, u32>(0)
        )?,
        2
    );
    assert_eq!(std::fs::read(&backup)?, bytes);
    Ok(())
}
