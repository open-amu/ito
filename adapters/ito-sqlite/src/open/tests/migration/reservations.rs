use std::path::Path;

use rusqlite::Connection;

use super::{existing, legacy, writer};
use crate::{Result, StoreError, open::tests::create};

fn v3(path: &Path) -> Result<()> {
    legacy(path)?;
    let db = Connection::open(path)?;
    db.execute_batch("PRAGMA foreign_keys=ON")?;
    for sql in [
        include_str!("../../../../migrations/004_store_history.sql"),
        include_str!("../../../../migrations/005_dispatch_revision.sql"),
        include_str!("../../../../migrations/006_recovery.sql"),
        include_str!("../../../../migrations/007_identities.sql"),
        include_str!("../../../../migrations/008_event_freeze.sql"),
        include_str!("../../../../migrations/009_inventory.sql"),
    ] {
        db.execute_batch(sql)?;
    }
    // One pending request in the original window. The allocator has advanced
    // past that request, so it cannot be reconstructed from the pending IDs.
    db.execute_batch(
        "INSERT INTO store_epochs VALUES (11, NULL, 'upgraded');
         INSERT INTO principals VALUES (3, 1, 1);
         UPDATE identity_sequence SET serial=42;
         INSERT INTO identity_reservations(principal_id,request_id,window_id,identity,expires_at)
         VALUES (3, 4, 19, (11 << 32) | 23, 200);
         PRAGMA user_version=3;",
    )?;
    Ok(())
}

#[test]
fn upgrading_v3_preserves_pending_identities_and_the_high_water_mark() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("state.db");
    v3(&path)?;
    let db = writer(&path, existing())?;
    let copy = Connection::open(dir.path().join("state.db.before-v3.bak"))?;
    for (conn, version) in [(&copy, 3), (&db, 4)] {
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
        assert_eq!(added, if version == 4 { 3 } else { 0 });
    }
    Ok(())
}

#[test]
fn a_v4_store_requires_reservation_limits_and_both_lookup_indexes() -> Result<()> {
    for fault in [
        "DROP TABLE reservation_limits",
        "DROP INDEX reservation_principal_expiry",
        "DROP INDEX reservation_output",
    ] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("state.db");
        writer(&path, create())?.execute_batch(fault)?;
        assert!(matches!(
            writer(&path, existing()),
            Err(StoreError::UnsupportedFormat)
        ));
    }
    Ok(())
}
