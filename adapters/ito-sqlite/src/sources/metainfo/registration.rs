//! A refused choice can leave the successor without a selection. Its old
//! file numbering still constrains registration and legacy attachments.

use crate::{Result, SqliteStore, StoreError, authority, projection, selection};
use ito_domain::{Execution, FileManifest, ManifestId};
use ito_ports::store::{Claim, History};
use rusqlite::{Connection, params};

pub(super) fn check_owner(db: &Connection, history: History, owner: Execution) -> Result<()> {
    authority::check_history(db, history)?;
    let task = projection::task(db, owner.task)?.ok_or(StoreError::StalePlan)?;
    if task.execution() != owner
        || task.is_frozen()
        || projection::claim(db, task.download().output)? != Claim::held_by(&task)
    {
        return Err(StoreError::StalePlan);
    }
    Ok(())
}

// The same snapshot covers a local layout, its predecessor before the
// first choice, and metadata that could have arrived without any choice.
pub(super) fn manifest(
    db: &Connection,
    owner: Execution,
    proposed: Option<&FileManifest>,
) -> Result<Option<ManifestId>> {
    let mut query = db.prepare_cached(
        "SELECT coalesce(l.manifest_id,m.manifest_id),
                i.layout_execution IS l.execution_id AND
                 (l.execution_id IS NULL OR m.task_id IS NULL OR
                 (l.manifest_id=m.manifest_id AND l.layout=m.layout)),
                coalesce(l.layout,m.layout)
         FROM retirement_inputs i
         LEFT JOIN content_layouts l ON l.execution_id=i.layout_execution
         LEFT JOIN metadata_source_sets m ON m.task_id=?2
         WHERE i.origin=?1",
    )?;
    let mut rows = query.query(params![owner.id.get(), owner.task.get()])?;
    let row = rows.next()?.ok_or(StoreError::Corrupt)?;
    if !row.get::<_, bool>(1)? {
        return Err(StoreError::Corrupt);
    }
    let Some(manifest_id) = row.get::<_, Option<u64>>(0)? else {
        return Ok(None);
    };
    let manifest = ManifestId::new(manifest_id).ok_or(StoreError::Corrupt)?;
    if let Some(layout) = proposed
        && (layout.manifest_id() != manifest
            || row.get_ref(2)?.as_blob().map_err(|_| StoreError::Corrupt)?
                != selection::encode_layout(layout))
    {
        return Err(StoreError::StalePlan);
    }
    Ok(Some(manifest))
}

impl SqliteStore {
    /// Read the immutable layout identifier for the current claim holder,
    /// including any inherited layout. None means no layout was recorded.
    /// This grants no writer access. Refresh the task after a stale plan.
    pub fn registration_manifest(
        &self,
        history: History,
        owner: Execution,
    ) -> Result<Option<ManifestId>> {
        self.read(|db| {
            check_owner(db, history, owner)?;
            manifest(db, owner, None)
        })
    }
}
