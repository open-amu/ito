//! Data-dependent migration steps. Reference databases never execute these hooks.

use rusqlite::{Connection, Transaction};

use super::OpenMode;
use crate::{Result, StoreError};

pub(super) fn create_profile(db: &Transaction<'_>, mode: OpenMode) -> Result<()> {
    let OpenMode::Create { profile, epoch } = mode else {
        return Err(StoreError::UnsupportedFormat);
    };
    db.execute(
        "INSERT INTO store_meta(singleton, profile_id, store_epoch) VALUES (1, ?1, ?2)",
        [i64::try_from(profile.get())?, i64::try_from(epoch.get())?],
    )?;
    Ok(())
}

pub(super) fn seed_history(db: &Transaction<'_>, mode: OpenMode) -> Result<()> {
    let reason = match mode {
        OpenMode::Create { .. } => "created",
        OpenMode::Existing { .. } | OpenMode::Restore { .. } => "upgraded",
    };
    db.execute(
        "INSERT INTO store_epochs(store_epoch, reason) SELECT store_epoch, ?1 FROM store_meta",
        [reason],
    )?;
    Ok(())
}

pub(super) fn verify_epoch(db: &Connection) -> Result<()> {
    let latest: bool = db.query_row(
        "SELECT store_epoch IS (SELECT max(store_epoch) FROM store_epochs)
         FROM store_meta WHERE singleton = 1",
        [],
        |r| r.get(0),
    )?;
    if !latest {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

/// Versions before v3 had no disjoint ranges. Fail closed if a legacy
/// identifier already occupies the partitioned namespace.
pub(super) fn verify_legacy(db: &Connection) -> Result<()> {
    // v2 may already have reused an ID or attempt after a previous restore.
    // Changing the allocator now cannot repair ambiguous client references.
    if db
        .prepare(
            "SELECT 1 FROM store_epochs WHERE reason='restored' AND EXISTS (SELECT 1 FROM tasks)",
        )?
        .exists([])?
    {
        return Err(StoreError::AmbiguousHistory);
    }
    let invalid: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM tasks WHERE task_id > 4294967295)
             OR EXISTS (SELECT 1 FROM executions WHERE execution_id > 4294967295)
             OR EXISTS (SELECT 1 FROM store_meta WHERE store_epoch > 2147483647)",
        [],
        |r| r.get(0),
    )?;
    if invalid {
        return Err(StoreError::OutOfRange);
    }
    Ok(())
}

pub(super) fn verify_allocator(db: &Connection) -> Result<()> {
    let valid = db
        .prepare(
            "SELECT 1 FROM identity_sequence s JOIN store_meta m USING (store_epoch)
         WHERE s.singleton=1 AND ((s.store_epoch << 32) | s.serial) >= max(
           coalesce((SELECT max(task_id) FROM tasks),0),
           coalesce((SELECT max(execution_id) FROM executions),0),
           coalesce((SELECT max(identity) FROM identity_reservations),0)
         )",
        )?
        .exists([])?;
    if !valid {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

/// A partial group cannot safely be reconstructed or treated as synthetic.
pub(super) fn verify_v6(db: &Connection) -> Result<()> {
    crate::watch::validate_log(db)?;
    if db
        .prepare(
            "SELECT 1 FROM file_manifests m LEFT JOIN claims c USING(execution_id)
         WHERE m.file_count!=(SELECT count(*) FROM artifacts a WHERE a.execution_id=m.execution_id)
            OR (CASE WHEN c.execution_id IS NULL THEN 0 ELSE m.file_count END)
                !=(SELECT count(*) FROM file_claims f WHERE f.execution_id=m.execution_id)",
        )?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
