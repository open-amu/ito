//! A live claim and the stored choice can be on different executions.
//! A cached span never skips validation of the source or any selected pin.

use crate::{Result, StoreError, files};
use ito_domain::{Binding, ExecutionId, FileId, ManifestId, SelectionKey, SelectionVersion};
use ito_ports::store::History;
use rusqlite::{Connection, OptionalExtension, params};

// Historical payload mappings outlive selection changes and release. Require
// the exact current readback and live physical claims even for a known span.
pub(super) fn check_writer(
    db: &Connection,
    history: History,
    binding: Binding,
    key: SelectionKey,
) -> Result<()> {
    let execution = binding.attempt.execution.id;
    let base_count = db
        .prepare_cached(
            "SELECT f.file_count FROM content_layouts l
             JOIN bindings b USING(execution_id,binding_id)
             JOIN file_manifests f USING(execution_id)
             JOIN control_actions a USING(execution_id,binding_id,manifest_id)
             WHERE l.execution_id=?1 AND l.binding_id=?2 AND b.attempt=?3 AND b.active=1
               AND l.manifest_id=?4 AND a.selection_version=?5 AND a.issued_epoch=?6
               AND a.kind='select' AND a.state='applied'",
        )?
        .query_row(
            params![
                execution.get(),
                binding.id.get(),
                binding.attempt.number.get(),
                key.manifest_id.get(),
                key.selection_version.get(),
                history.epoch.get(),
            ],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(StoreError::Corrupt)?;
    files::check_count(db, execution, base_count)?;
    Ok(())
}

pub(super) fn check_members(
    db: &Connection,
    owner: ExecutionId,
    layout: ExecutionId,
    selected: SelectionVersion,
    manifest: ManifestId,
    file: FileId,
) -> Result<()> {
    // A shared piece can span several payloads. Check every pin in this
    // bounded selection, without scanning files retained from old choices.
    let (complete, selected) = db
        .prepare_cached(
            "SELECT count(c.file_token)=s.member_count AND count(m.file_id)=s.member_count,
                    count(*) FILTER (WHERE m.file_id=?3)=1
             FROM selections s
             LEFT JOIN selection_members m USING(execution_id,selection_version)
             LEFT JOIN payloads p ON p.execution_id=?4 AND p.file_id=m.file_id
             LEFT JOIN payload_claims c ON c.execution_id=p.execution_id AND c.file_token=p.file_token
             WHERE s.execution_id=?1 AND s.selection_version=?2
               AND s.manifest_id=?5 GROUP BY s.member_count",
        )?
        .query_row(
            params![
                layout.get(),
                selected.get(),
                file.get().to_be_bytes(),
                owner.get(),
                manifest.get()
            ],
            |row| Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?)),
        )
        .optional()?
        .ok_or(StoreError::Corrupt)?;
    if !complete {
        return Err(StoreError::Corrupt);
    }
    if !selected {
        return Err(StoreError::Unauthorized);
    }
    Ok(())
}
