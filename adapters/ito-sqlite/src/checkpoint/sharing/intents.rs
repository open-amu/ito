//! A command survives every writer generation and restore. Only a seal
//! for the current writer may authorize an actual upload.

pub(super) mod stop;
pub(crate) use stop::SharingRecord;
mod validate;
pub(crate) use validate::validate_intents;

use super::Setting;
use crate::{Result, SqliteStore, StoreError, authority, columns, projection};
use ito_domain::{ControlVersion, Task, TaskId};
use ito_ports::{
    acceptance::{PrincipalId, Receipt, Scope},
    sharing::SharingIntent,
    store::{History, StoreFailure},
};
use rusqlite::{Connection, Row, params};
use sha2::{Digest, Sha256};

fn digest(identity: [u64; 10], policy: SharingIntent) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"ito/sharing-intent/1");
    for field in identity {
        hash.update(field.to_be_bytes());
    }
    hash.update(policy.bytes());
    hash.finalize().into()
}

pub(crate) fn save_intent(
    db: &Connection,
    principal: PrincipalId,
    receipt: Receipt,
    policy: SharingIntent,
) -> Result<()> {
    let hash = digest(
        [
            receipt.window.history.profile.get(),
            principal.get(),
            receipt.epoch.get(),
            receipt.window.serial.get(),
            receipt.request.get(),
            receipt.operation.get(),
            receipt.task.get(),
            receipt.control_version.get(),
            receipt.revision.get(),
            receipt.sequence.get(),
        ],
        policy,
    );
    if db.execute(
        "INSERT INTO sharing_intents(task_id,control_version,operation_id,policy,digest)
         VALUES(?1,?2,?3,?4,?5)",
        params![
            receipt.task.get(),
            receipt.control_version.get(),
            receipt.operation.get(),
            policy.bytes(),
            hash
        ],
    )? != 1
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

fn read(row: &Row<'_>) -> Result<SharingRecord> {
    let policy = SharingIntent::from_bytes(columns::fixed(row, "policy")?)
        .map_err(|_| StoreError::Corrupt)?;
    let version = row.get("control_version")?;
    let hash = digest(
        [
            row.get("profile_id")?,
            row.get("principal_id")?,
            row.get("store_epoch")?,
            row.get("window_id")?,
            row.get("request_id")?,
            row.get("operation_id")?,
            row.get("task_id")?,
            version,
            row.get("revision")?,
            row.get("seq")?,
        ],
        policy,
    );
    if !policy.managed() || (version == 1 && policy == SharingIntent::default()) {
        return Err(StoreError::Corrupt);
    }
    SharingRecord::read(row, policy, hash)
}

pub(crate) fn original(db: &Connection, receipt: Receipt) -> Result<SharingIntent> {
    let mut stmt = db.prepare_cached(
        "SELECT * FROM sharing_records WHERE operation_id=?1 AND task_id=?2 AND control_version=?3",
    )?;
    let mut rows = stmt.query([
        receipt.operation.get(),
        receipt.task.get(),
        receipt.control_version.get(),
    ])?;
    Ok(read(rows.next()?.ok_or(StoreError::Corrupt)?)?.intent)
}

// A historical list update must never pick up an edit accepted after it.
pub(crate) fn intent(
    db: &Connection,
    task: TaskId,
    version: ControlVersion,
) -> Result<Option<SharingIntent>> {
    Ok(record(db, task, version)?.map(|value| value.intent))
}

pub(crate) fn record(
    db: &Connection,
    task: TaskId,
    version: ControlVersion,
) -> Result<Option<SharingRecord>> {
    let mut stmt = db.prepare_cached(
        "SELECT * FROM sharing_records WHERE task_id=?1 AND control_version<=?2
         ORDER BY control_version DESC LIMIT 1",
    )?;
    let mut rows = stmt.query([task.get(), version.get()])?;
    rows.next()?.map(read).transpose()
}

pub(crate) fn policy(
    db: &Connection,
    history: History,
    task: TaskId,
    version: ControlVersion,
) -> Result<SharingIntent> {
    if let Some(policy) = intent(db, task, version)? {
        return Ok(policy);
    }
    setting(db, history, task, version)
}

pub(crate) fn setting(
    db: &Connection,
    history: History,
    task: TaskId,
    version: ControlVersion,
) -> Result<SharingIntent> {
    let mut stmt = db.prepare_cached(
        "SELECT * FROM sharing_settings WHERE task_id=?1 AND issued_epoch=?2 AND control_version<=?3",
    )?;
    let mut rows = stmt.query([task.get(), history.epoch.get(), version.get()])?;
    let Some(row) = rows.next()? else {
        return Ok(SharingIntent::default());
    };
    let (_, policy) = Setting::read(row)?;
    Ok(SharingIntent::new(&policy))
}

impl SqliteStore {
    /// Read the policy under the same authority and version as a local edit.
    pub fn sharing_policy(
        &self,
        scope: Scope,
        task: TaskId,
        expected: ControlVersion,
    ) -> Result<SharingIntent> {
        self.read(|db| {
            authority::check(db, scope)?;
            if !authority::owns(db, scope, task)? {
                return Err(StoreError::Unauthorized);
            }
            if !db
                .prepare_cached("SELECT 1 FROM tasks WHERE task_id=?1 AND control_version=?2")?
                .exists([task.get(), expected.get()])?
            {
                return Err(StoreError::Busy);
            }
            policy(db, scope.history(), task, expected)
        })
    }

    /// Check whether all user commands since a worker's previous version
    /// were sharing edits. This never grants a send or supersedes a seal.
    pub fn sharing_edits(
        &self,
        history: History,
        task: &Task,
        previous: ControlVersion,
    ) -> std::result::Result<bool, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            let id = task.execution().task;
            if projection::task(db, id)?.as_ref() != Some(task) {
                return Err(StoreError::StalePlan);
            }
            if previous.get() >= task.control_version().get() {
                return Ok(previous == task.control_version());
            }
            // The last non-sharing command bounds the entire suffix.
            // A task without any earlier receipt cannot prove continuity.
            let mut stmt = db.prepare_cached(
                "SELECT r.control_version FROM operations o LEFT JOIN receipts r
                   USING(operation_id,task_id,principal_id)
                 WHERE o.task_id=?1 AND o.kind!='configure_sharing'
                 ORDER BY o.operation_id DESC LIMIT 1",
            )?;
            let mut rows = stmt.query([id.get()])?;
            let last = rows.next()?.ok_or(StoreError::Corrupt)?.get::<_, u64>(0)?;
            Ok(last <= previous.get())
        })
        .map_err(Into::into)
    }
}
