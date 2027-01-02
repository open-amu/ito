//! Replays and delayed reports need the historical group. Releasing an
//! output deletes only live claims, never the file-to-token mapping.

use super::{layout, saved};
use crate::{Result, StoreError, files};
use ito_domain::{Binding, ExecutionId, FileId, FileSpan, ManifestId, Selection, SelectionKey};
use ito_ports::{
    acceptance::Receipt,
    files::{Manifest, Payload, SelectionInput},
};
use rusqlite::{Connection, OptionalExtension, params};

/// Resolve immutable coordinates only after the caller verified membership.
pub(crate) fn span(
    db: &Connection,
    execution: ExecutionId,
    manifest: ManifestId,
    file: FileId,
) -> Result<FileSpan> {
    let bytes = db
        .prepare_cached(
            "SELECT layout FROM content_layouts WHERE execution_id=?1 AND manifest_id=?2",
        )?
        .query_row([execution.get(), manifest.get()], |row| {
            row.get::<_, Vec<u8>>(0)
        })
        .optional()?
        .ok_or(StoreError::Corrupt)?;
    layout::decode(manifest, &bytes)?
        .file(file)
        .map_err(|_| StoreError::Corrupt)
}

pub(crate) fn existing(
    db: &Connection,
    execution: ExecutionId,
    files: &[FileId],
) -> Result<Vec<Payload>> {
    let mut found = Vec::new();
    for page in files.chunks(crate::member_pages::SIZE) {
        // Sparse choices should cost one lookup per requested slot, even
        // when an old selection claimed the whole torrent.
        let slots = std::iter::repeat_n("?", page.len())
            .collect::<Vec<_>>()
            .join(",");
        let mut lookup = db.prepare_cached(&format!(
            "SELECT * FROM payload_locations WHERE execution_id=?1 AND file_id IN ({slots}) ORDER BY file_id"
        ))?;
        lookup.raw_bind_parameter(1, execution.get())?;
        for (index, file) in page.iter().enumerate() {
            lookup.raw_bind_parameter(index + 2, file.get().to_be_bytes())?;
        }
        let mut rows = lookup.raw_query();
        while let Some(row) = rows.next()? {
            found.push(saved::payload(row)?);
        }
    }
    Ok(found)
}

pub(super) struct Group {
    pub(super) choice: Selection,
    base: Manifest,
    payloads: Vec<Payload>,
    operation: Option<u64>,
}

fn load(db: &Connection, binding: Binding, key: SelectionKey) -> Result<Option<Group>> {
    let owner = binding.attempt.execution;
    let header = db
        .query_row(
            "SELECT layout,member_count,(t.released OR NOT x.active),s.operation_id FROM selections s
         JOIN content_layouts l USING(execution_id,manifest_id)
         JOIN bindings b USING(execution_id,binding_id)
         JOIN executions x USING(execution_id) JOIN tasks t USING(task_id)
         WHERE l.execution_id=?1 AND s.manifest_id=?2 AND s.selection_version=?3
           AND b.binding_id=?4 AND b.attempt=?5 AND x.task_id=?6 AND x.generation=?7
           AND x.instance_id=?8 AND x.instance_epoch=?9",
            params![
                owner.id.get(),
                key.manifest_id.get(),
                key.selection_version.get(),
                binding.id.get(),
                binding.attempt.number.get(),
                owner.task.get(),
                owner.generation.get(),
                owner.session.instance.get(),
                owner.session.epoch.get()
            ],
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, usize>(1)?,
                    r.get::<_, bool>(2)?,
                    r.get(3)?,
                ))
            },
        )
        .optional()?;
    let Some((layout, count, released, operation)) = header else {
        return Ok(None);
    };
    group(db, owner.id, key, layout, count, released, operation).map(Some)
}

pub(super) fn group(
    db: &Connection,
    execution: ExecutionId,
    key: SelectionKey,
    layout: Vec<u8>,
    count: usize,
    released: bool,
    operation: Option<u64>,
) -> Result<Group> {
    if !(1..=layout::slot_count(layout.len())?).contains(&count) {
        return Err(StoreError::Corrupt);
    }
    let manifest = layout::decode(key.manifest_id, &layout)?;
    // The v7 validation hook also checks archived layouts before the
    // saved_files migration. Those formats only had internal names.
    let query = if db.table_exists(Some("main"), "saved_files")? {
        "SELECT p.* FROM selection_members m CROSS JOIN payload_locations p USING(execution_id,file_id)
         WHERE m.execution_id=?1 AND m.selection_version=?2 AND m.file_id>?3 ORDER BY m.file_id LIMIT ?4"
    } else {
        "SELECT p.* FROM selection_members m CROSS JOIN payloads p USING(execution_id,file_id)
         WHERE m.execution_id=?1 AND m.selection_version=?2 AND m.file_id>?3 ORDER BY m.file_id LIMIT ?4"
    };
    let mut payloads = Vec::with_capacity(count);
    let mut ids = Vec::with_capacity(count);
    crate::member_pages::scan(
        db,
        query,
        &[execution.get(), key.selection_version.get()],
        |row| {
            if ids.len() >= count {
                return Err(StoreError::Corrupt);
            }
            let item = saved::payload(row)?;
            ids.push(item.file_id);
            let id = item.file_id.get().to_be_bytes();
            payloads.push(item);
            Ok(id)
        },
    )?;
    if ids.len() != count {
        return Err(StoreError::Corrupt);
    }
    let choice = Selection::rebuild(&manifest, key.selection_version, &ids)
        .map_err(|_| StoreError::Corrupt)?;
    let base = files::load(db, execution)?.ok_or(StoreError::Corrupt)?;
    Payload::check_group(&base, &payloads).map_err(|_| StoreError::Corrupt)?;
    if !released {
        files::check_held(db, execution, &base)?;
        super::check_claims(db, execution)?;
    }
    Ok(Group {
        choice,
        base,
        payloads,
        operation,
    })
}

pub(crate) fn files(
    db: &Connection,
    binding: Binding,
    key: SelectionKey,
) -> Result<(Selection, Manifest, Vec<Payload>)> {
    let group = load(db, binding, key)?.ok_or(StoreError::Corrupt)?;
    Ok((group.choice, group.base, group.payloads))
}

pub(crate) fn check_replay(
    db: &Connection,
    receipt: Receipt,
    input: &SelectionInput,
) -> Result<()> {
    use ito_ports::files::SelectionOrigin;
    let binding = match input.origin() {
        SelectionOrigin::Metainfo(content) => {
            return super::preselection::replay(db, receipt, content, input.choice());
        }
        SelectionOrigin::Writer(binding) => binding,
    };
    if super::preselection::preceded_dispatch(
        db,
        binding.attempt.execution.id,
        input.choice().selection_version().get(),
    )? {
        return Err(StoreError::RequestConflict);
    }
    let group = load(db, binding, input.choice().key())?.ok_or(StoreError::RequestConflict)?;
    if group.operation != Some(receipt.operation.get()) || &group.choice != input.choice() {
        return Err(StoreError::RequestConflict);
    }
    Ok(())
}
