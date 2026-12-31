//! Restore establishes an independent identity range before activating the backup.

use ito_domain::TaskId;
use ito_ports::store::StoreEpoch;
use rusqlite::{OptionalExtension, Transaction};

use crate::{Result, StoreError, commit, network, projection};

pub(super) fn begin_epoch(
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
    crate::keys::restore(db, previous)?;
    network::reset_after_restore(db, previous, epoch)?;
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
    // An abandoned internal addition has no receipt and cannot be
    // retried in the restored epoch. Independent windows stay intact.
    db.execute(
        "DELETE FROM request_windows WHERE pending_add=1 AND store_epoch=?1",
        [old_epoch],
    )?;
    if db
        .prepare("SELECT 1 FROM identity_reservations")?
        .exists([])?
        || db
            .prepare("SELECT 1 FROM request_windows WHERE pending_add=1")?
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
