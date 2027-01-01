//! Rebuild each option from its own last accepted command. Historical
//! reads cannot see a replacement accepted at a later control version.

mod change;
pub(crate) use change::changes;
mod continuous;
mod operand;
mod validate;
pub(crate) use operand::{decode, encode};
pub(crate) use validate::validate;

use crate::{Result, StoreError, columns};
use ito_domain::{ControlVersion, TaskId};
use ito_ports::{
    acceptance::{PrincipalId, Receipt, TaskSetting},
    network::TransferSettings,
};
use rusqlite::{Connection, OptionalExtension, Row};
use sha2::{Digest, Sha256};

fn digest(identity: [u64; 10], kind: &str, operand: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"ito/task-setting/1");
    for field in identity {
        hash.update(field.to_be_bytes());
    }
    hash.update(kind.as_bytes());
    hash.update([0]);
    hash.update(operand);
    hash.finalize().into()
}

pub(crate) fn save(
    db: &Connection,
    principal: PrincipalId,
    receipt: Receipt,
    setting: TaskSetting,
) -> Result<()> {
    let (kind, bytes) = encode(setting)?;
    let proof = digest(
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
        kind,
        &bytes,
    );
    super::required(db.execute(
        "INSERT INTO task_edits(task_id,control_version,operation_id,kind,operand,digest)
         VALUES (?1,?2,?3,?4,?5,?6)",
        rusqlite::params![
            receipt.task.get(),
            receipt.control_version.get(),
            receipt.operation.get(),
            kind,
            bytes,
            proof
        ],
    )?)
}

pub(crate) fn read(row: &Row<'_>) -> Result<TaskSetting> {
    let kind = row
        .get_ref("kind")?
        .as_str()
        .map_err(|_| StoreError::Corrupt)?;
    let bytes = columns::bytes(row, "operand")?;
    let setting = decode(kind, bytes)?;
    let task = TaskId::new(row.get("task_id")?).ok_or(StoreError::Corrupt)?;
    let proof = digest(
        [
            row.get("profile_id")?,
            row.get("principal_id")?,
            row.get("store_epoch")?,
            row.get("window_id")?,
            row.get("request_id")?,
            row.get("operation_id")?,
            task.get(),
            row.get("control_version")?,
            row.get("revision")?,
            row.get("seq")?,
        ],
        kind,
        bytes,
    );
    if proof != columns::fixed(row, "digest")? || setting.check(task).is_err() {
        return Err(StoreError::Corrupt);
    }
    Ok(setting)
}

pub(crate) fn original(db: &Connection, receipt: Receipt) -> Result<TaskSetting> {
    let mut query=db.prepare_cached(
        "SELECT * FROM task_edit_records WHERE operation_id=?1 AND task_id=?2 AND control_version=?3",
    )?;
    let mut rows = query.query([
        receipt.operation.get(),
        receipt.task.get(),
        receipt.control_version.get(),
    ])?;
    read(rows.next()?.ok_or(StoreError::Corrupt)?)
}

// Rebuild at the issued version even for an older writer. A new explicit
// selection resets preference. A handoff of the same selection does not.
pub(crate) fn transfer(
    db: &Connection,
    task: TaskId,
    version: ControlVersion,
) -> Result<TransferSettings> {
    let mut latest = db.prepare_cached(
        "SELECT * FROM task_edit_records WHERE task_id=?1 AND kind=?2 AND control_version<=?3
         ORDER BY control_version DESC LIMIT 1",
    )?;
    let mut settings = TransferSettings {
        continuous_from: continuous::start(db, task, version)?,
        ..Default::default()
    };
    for kind in ["limits", "files"] {
        let mut rows = latest.query(rusqlite::params![task.get(), kind, version.get()])?;
        let Some(row) = rows.next()? else { continue };
        match read(row)? {
            TaskSetting::Limits(limits) => settings.limits = limits,
            TaskSetting::Files { first, .. } => {
                // Bound the selection probe on both sides. A refusal returns
                // to the old members but cannot revive their slot preference.
                let kept = db
                    .prepare_cached(
                        "SELECT NOT EXISTS (
                        SELECT 1 FROM operations o WHERE o.task_id=?1 AND o.kind='select'
                         AND o.operation_id>?2 AND o.operation_id<=r.operation_id)
                       FROM receipts r WHERE r.task_id=?1 AND r.control_version=?3
                         AND r.operation_id>=?2",
                    )?
                    .query_row([task.get(), row.get("operation_id")?, version.get()], |r| {
                        r.get::<_, bool>(0)
                    })
                    .optional()?
                    .ok_or(StoreError::Corrupt)?;
                if kept {
                    settings.first = first;
                }
            }
            TaskSetting::Queue(_) | TaskSetting::Trackers(_) | TaskSetting::Sharing(_) => {
                return Err(StoreError::Corrupt);
            }
        }
    }
    Ok(settings)
}
