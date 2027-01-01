//! Decode historical facts directly. The current task may already be many revisions ahead.

pub(super) mod setting;

use std::num::NonZeroU64;

use ito_domain::{
    ControlVersion, Desired, ManifestId, Revision, SelectionKey, SelectionStatus, SelectionVersion,
    TaskId,
};
use ito_ports::watch::{CreationStage, Projection};
use rusqlite::Row;

use crate::{Result, StoreError};

pub(crate) fn encode_stage(stage: CreationStage) -> &'static str {
    match stage {
        CreationStage::Ready => "ready",
        CreationStage::Dispatching => "dispatching",
        CreationStage::Uncertain => "uncertain",
        CreationStage::Bound => "bound",
        CreationStage::Rejected => "rejected",
        CreationStage::Superseded => "superseded",
        CreationStage::Quarantined => "quarantined",
    }
}

fn stage(value: &str) -> Result<CreationStage> {
    match value {
        "ready" => Ok(CreationStage::Ready),
        "dispatching" => Ok(CreationStage::Dispatching),
        "uncertain" => Ok(CreationStage::Uncertain),
        "bound" => Ok(CreationStage::Bound),
        "rejected" => Ok(CreationStage::Rejected),
        "superseded" => Ok(CreationStage::Superseded),
        "quarantined" => Ok(CreationStage::Quarantined),
        _ => Err(StoreError::Corrupt),
    }
}

fn selection(row: &Row<'_>) -> Result<(Option<SelectionKey>, Option<SelectionStatus>)> {
    let latest = match (
        row.get("manifest_id")?,
        row.get("latest_selection_version")?,
    ) {
        (Some(id), Some(version)) => Some(SelectionKey {
            manifest_id: ManifestId::new(id).ok_or(StoreError::Corrupt)?,
            selection_version: SelectionVersion::new(version).ok_or(StoreError::Corrupt)?,
        }),
        (None, None) => None,
        _ => return Err(StoreError::Corrupt),
    };
    let version = row.get::<_, Option<u64>>("selection_version")?;
    let status = row.get::<_, Option<String>>("selection_status")?;
    let (version, status) = match (version, status) {
        (None, None) => return Ok((latest, None)),
        (Some(version), Some(status)) => (version, status),
        _ => return Err(StoreError::Corrupt),
    };
    let Some(last) = latest else {
        return Err(StoreError::Corrupt);
    };
    if version > last.selection_version.get() {
        return Err(StoreError::Corrupt);
    }
    let key = SelectionKey {
        manifest_id: last.manifest_id,
        selection_version: SelectionVersion::new(version).ok_or(StoreError::Corrupt)?,
    };
    let choice = match status.as_str() {
        "pending" => SelectionStatus::Pending(key),
        "confirmed" => SelectionStatus::Confirmed(key),
        _ => return Err(StoreError::Corrupt),
    };
    Ok((latest, Some(choice)))
}

pub(super) fn rejection(
    row: &Row<'_>,
) -> Result<Option<(SelectionVersion, ito_ports::store::SelectionRejection)>> {
    use ito_ports::store::SelectionRejection;
    match (
        row.get("declined")?,
        row.get::<_, Option<String>>("refusal")?,
    ) {
        (None, None) => Ok(None),
        (Some(version), Some(value)) => {
            let reason = match value.as_str() {
                "not_applied" => SelectionRejection::NotApplied,
                "pause_required" => SelectionRejection::PauseRequired,
                "pin_failed" => SelectionRejection::PinFailed,
                _ => return Err(StoreError::Corrupt),
            };
            Ok(Some((
                SelectionVersion::new(version).ok_or(StoreError::Corrupt)?,
                reason,
            )))
        }
        _ => Err(StoreError::Corrupt),
    }
}

pub(super) fn decode(row: &Row<'_>) -> Result<Projection> {
    let desired = match row.get::<_, String>("desired")?.as_str() {
        "run" => Desired::Run,
        "paused" => Desired::Paused,
        "removed" => Desired::Removed,
        _ => return Err(StoreError::Corrupt),
    };
    let (latest_selection, selection) = selection(row)?;
    let selection_rejection = rejection(row)?;
    if selection_rejection.map(|(version, _)| version.get()) != row.get("rejected_version")? {
        return Err(StoreError::Corrupt);
    }
    let projection = Projection {
        selection_rejection,
        progress: crate::projection::completion::decode(row)?,
        sequence: NonZeroU64::new(row.get("seq")?).ok_or(StoreError::Corrupt)?,
        task: TaskId::new(row.get("task_id")?).ok_or(StoreError::Corrupt)?,
        revision: Revision::new(row.get("revision")?).ok_or(StoreError::Corrupt)?,
        control_version: ControlVersion::new(row.get("control_version")?)
            .ok_or(StoreError::Corrupt)?,
        creation: stage(&row.get::<_, String>("creation")?)?,
        selection,
        latest_selection,
        desired,
        frozen: row.get("frozen")?,
        recheck_requested: row.get("recheck_requested")?,
        paused: row.get("paused")?,
        released: row.get("released")?,
    };
    let kind = row
        .get_ref("kind")?
        .as_str()
        .map_err(|_| StoreError::Corrupt)?;
    let setting = matches!(kind, "configure_task" | "configure_sharing").then_some(kind);
    if setting != row.get::<_, Option<String>>("setting_command")?.as_deref() {
        return Err(StoreError::Corrupt);
    }
    if setting.is_some() {
        if setting::setting_digest(&projection)? != crate::columns::fixed(row, "setting_digest")? {
            return Err(StoreError::Corrupt);
        }
    } else if row.get_ref("setting_digest")? != rusqlite::types::ValueRef::Null {
        return Err(StoreError::Corrupt);
    }
    Ok(projection)
}

#[cfg(test)]
mod tests;
