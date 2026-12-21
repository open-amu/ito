//! Decode historical facts directly. The current task may already be many revisions ahead.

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

fn selection(row: &Row<'_>) -> Result<Option<SelectionStatus>> {
    let manifest_id = row.get::<_, Option<u64>>("manifest_id")?;
    let selection_version = row.get::<_, Option<u64>>("selection_version")?;
    let status = row.get::<_, Option<String>>("selection_status")?;
    let Some(status) = status else {
        if manifest_id.is_some() || selection_version.is_some() {
            return Err(StoreError::Corrupt);
        }
        return Ok(None);
    };
    let key = SelectionKey {
        manifest_id: manifest_id
            .and_then(ManifestId::new)
            .ok_or(StoreError::Corrupt)?,
        selection_version: selection_version
            .and_then(SelectionVersion::new)
            .ok_or(StoreError::Corrupt)?,
    };
    match status.as_str() {
        "pending" => Ok(Some(SelectionStatus::Pending(key))),
        "confirmed" => Ok(Some(SelectionStatus::Confirmed(key))),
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
    Ok(Projection {
        sequence: NonZeroU64::new(row.get("seq")?).ok_or(StoreError::Corrupt)?,
        task: TaskId::new(row.get("task_id")?).ok_or(StoreError::Corrupt)?,
        revision: Revision::new(row.get("revision")?).ok_or(StoreError::Corrupt)?,
        control_version: ControlVersion::new(row.get("control_version")?)
            .ok_or(StoreError::Corrupt)?,
        creation: stage(&row.get::<_, String>("creation")?)?,
        selection: selection(row)?,
        desired,
        frozen: row.get("frozen")?,
        paused: row.get("paused")?,
        released: row.get("released")?,
    })
}

#[cfg(test)]
mod tests;
