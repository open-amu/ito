//! Every persisted control and unmatched reply carries the same action key.
//! Missing identifiers must not turn a selection into an ordinary control.

use ito_domain::{ManifestId, SelectionKey, SelectionVersion};
use ito_ports::control::ActionKind;
use rusqlite::Row;

use crate::{Result, StoreError};

pub(in crate::control) fn encode(kind: ActionKind) -> (&'static str, Option<u64>, Option<u64>) {
    match kind {
        ActionKind::Pause => ("pause", None, None),
        ActionKind::Resume => ("resume", None, None),
        ActionKind::Stop => ("stop", None, None),
        ActionKind::Select(key) => (
            "select",
            Some(key.manifest_id.get()),
            Some(key.selection_version.get()),
        ),
    }
}

pub(super) fn decode(row: &Row<'_>) -> Result<ActionKind> {
    let name: String = row.get("kind")?;
    match (
        name.as_str(),
        row.get("manifest_id")?,
        row.get("selection_version")?,
    ) {
        ("pause", None, None) => Ok(ActionKind::Pause),
        ("resume", None, None) => Ok(ActionKind::Resume),
        ("stop", None, None) => Ok(ActionKind::Stop),
        ("select", Some(manifest_id), Some(selection_version)) => {
            Ok(ActionKind::Select(SelectionKey {
                manifest_id: ManifestId::new(manifest_id).ok_or(StoreError::Corrupt)?,
                selection_version: SelectionVersion::new(selection_version)
                    .ok_or(StoreError::Corrupt)?,
            }))
        }
        _ => Err(StoreError::Corrupt),
    }
}
