//! Reproduce each historical format using a fixed set of migrations.
//! Later samples reuse the v1 window. Only the v2 sample adds writers.

use std::path::Path;

use rusqlite::Connection;

use crate::Result;

pub(super) fn v1_request_window(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    for sql in [
        include_str!("../../../migrations/001_meta.sql"),
        include_str!("../../../migrations/002_projection.sql"),
        include_str!("../../../migrations/003_acceptance.sql"),
        include_str!("fixtures/v1_request_window.sql"),
    ] {
        db.execute_batch(sql)?;
    }
    Ok(db)
}

fn with_history_schema(path: &Path) -> Result<Connection> {
    let db = v1_request_window(path)?;
    db.execute_batch("PRAGMA foreign_keys=ON")?;
    db.execute_batch(include_str!("../../../migrations/004_store_history.sql"))?;
    Ok(db)
}

pub(super) fn v2_writer_history(path: &Path) -> Result<Connection> {
    let db = with_history_schema(path)?;
    db.execute_batch(include_str!("fixtures/v2_writer_history.sql"))?;
    Ok(db)
}

pub(super) fn v3_pending_reservation(path: &Path) -> Result<Connection> {
    let db = with_history_schema(path)?;
    for sql in [
        include_str!("../../../migrations/005_dispatch_revision.sql"),
        include_str!("../../../migrations/006_recovery.sql"),
        include_str!("../../../migrations/007_identities.sql"),
        include_str!("../../../migrations/008_event_freeze.sql"),
        include_str!("../../../migrations/009_inventory.sql"),
        include_str!("fixtures/v3_pending_reservation.sql"),
    ] {
        db.execute_batch(sql)?;
    }
    Ok(db)
}

pub(super) fn v4_accepted_creation(path: &Path) -> Result<Connection> {
    let db = v3_pending_reservation(path)?;
    db.execute_batch(include_str!(
        "../../../migrations/010_reservation_limits.sql"
    ))?;
    db.execute_batch(include_str!("fixtures/v4_accepted_creation.sql"))?;
    Ok(db)
}
