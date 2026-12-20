//! Restore establishes an independent identity range before activating the backup.

use ito_domain::TaskId;
use ito_ports::service::StoreEpoch;
use rusqlite::{Connection, OptionalExtension, Transaction};

use crate::{Result, StoreError, commit, projection};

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

pub(super) fn activate(
    db: &Transaction<'_>,
    previous: StoreEpoch,
    epoch: StoreEpoch,
) -> Result<()> {
    let new_epoch = i64::from(i32::try_from(epoch.get())?);
    let old_epoch = i64::try_from(previous.get())?;
    let inserted = db.execute(
        "INSERT INTO store_epochs(store_epoch, previous_epoch, reason)
         VALUES (?1, ?2, 'restored')",
        [new_epoch, old_epoch],
    )?;
    if inserted != 1 {
        return Err(StoreError::Corrupt);
    }
    if db.execute(
        "UPDATE store_meta SET store_epoch = ?1 WHERE singleton = 1 AND store_epoch = ?2",
        [new_epoch, old_epoch],
    )? != 1
    {
        return Err(StoreError::WrongEpoch);
    }
    // Authorization may have been revoked since the backup. The host must
    // revalidate each principal before any request or receipt is visible.
    db.execute(
        "UPDATE principals SET active = 0, authorization=authorization+1 WHERE active = 1",
        [],
    )?;
    if db
        .prepare("SELECT 1 FROM principals WHERE active = 1")?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    db.execute("DELETE FROM identity_reservations", [])?;
    if db
        .prepare("SELECT 1 FROM identity_reservations")?
        .exists([])?
        || db.execute(
            "UPDATE identity_sequence SET store_epoch=?1,serial=0 WHERE store_epoch=?2",
            [new_epoch, old_epoch],
        )? != 1
    {
        return Err(StoreError::Corrupt);
    }
    if db.execute(
        "UPDATE recovery_barrier SET store_epoch=?1, verified=0 WHERE singleton=1 AND store_epoch=?2",
        [new_epoch, old_epoch],
    )? != 1 {
        return Err(StoreError::Corrupt);
    }
    freeze_inherited(db)
}

// Every inherited execution might have dispatched again after the backup.
// Keep its attempt history and output claim. Ordinary startup does not enter
// this path. A second restore never counts the same hold twice.
fn freeze_inherited(db: &Transaction<'_>) -> Result<()> {
    let mut next = db.prepare(
        "SELECT task_id FROM tasks WHERE task_id>?1 AND frozen_after_restore=0 AND released=0 ORDER BY task_id LIMIT 1"
    )?;
    let mut after = 0_u64;
    while let Some(raw) = next.query_row([after], |r| r.get::<_, u64>(0)).optional()? {
        let id = TaskId::new(raw).ok_or(StoreError::Corrupt)?;
        let task = projection::task(db, id)?.ok_or(StoreError::Corrupt)?;
        commit::restore_hold(db, &task)?;
        after = raw;
    }
    Ok(())
}
