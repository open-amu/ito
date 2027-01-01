//! Order is authenticated. Reject a missing position, a different owner or
//! a broken format before exposing any envelope to the credential boundary.

use super::{Batch, SourceMode};
use crate::{Result, StoreError};
use ito_domain::{SourceId, TaskId};
use ito_ports::{
    sources::{
        MAX_CIPHERTEXT_BYTES, MAX_SOURCES, SealedEntry, SealedSources, SourceBinding, SourceKind,
    },
    store::ProfileId,
};
use rusqlite::{Connection, types::ValueRef};

// Startup has already checked foreign keys and row-level constraints.
// Validate relationships without allocating or decrypting cold payloads.
pub(crate) fn validate(db: &Connection) -> Result<()> {
    if db
        .prepare("SELECT 1 FROM network_source_inventory WHERE complete IS NOT 1")?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    super::metadata::validate(db)
}

struct Header {
    binding: SourceBinding,
    count: usize,
    retired: bool,
    tag: [u8; 32],
}

fn header(db: &Connection, task: TaskId, batch: Batch) -> Result<Option<Header>> {
    let mut query = db.prepare_cached(match batch {
        Batch::Initial => {
            "SELECT profile_id,source_id,entry_count,tag,complete,retired
                            FROM network_source_inventory WHERE task_id=?1"
        }
        Batch::Metadata => {
            "SELECT profile_id,source_id,entry_count,tag,complete,retired
                             FROM metadata_source_inventory WHERE task_id=?1"
        }
    })?;
    let mut rows = query.query([task.get()])?;
    let Some(row) = rows.next()? else {
        if db
            .prepare_cached(match batch {
                Batch::Initial => "SELECT 1 FROM network_sources WHERE task_id=?1",
                Batch::Metadata => "SELECT 1 FROM metadata_sources WHERE task_id=?1",
            })?
            .exists([task.get()])?
        {
            return Err(StoreError::Corrupt);
        }
        return Ok(None);
    };
    let count = row.get("entry_count")?;
    if !row.get::<_, bool>("complete")? || !(1..=MAX_SOURCES).contains(&count) {
        return Err(StoreError::Corrupt);
    }
    let ValueRef::Blob(tag) = row.get_ref("tag")? else {
        return Err(StoreError::Corrupt);
    };
    Ok(Some(Header {
        binding: SourceBinding {
            profile: ProfileId::new(row.get("profile_id")?).ok_or(StoreError::Corrupt)?,
            task,
            source: SourceId::new(row.get("source_id")?).ok_or(StoreError::Corrupt)?,
        },
        count,
        retired: row.get("retired")?,
        tag: tag.try_into().map_err(|_| StoreError::Corrupt)?,
    }))
}

// At reservation time the caller does not have a task number to authenticate
// yet. A sourced replay still requires the host to compare the stored tag.
pub(crate) fn check_mode(db: &Connection, task: TaskId, mode: SourceMode) -> Result<()> {
    if header(db, task, Batch::Initial)?.is_some() != matches!(mode, SourceMode::Sourced) {
        return Err(StoreError::RequestConflict);
    }
    Ok(())
}

pub(super) fn has_metadata(db: &Connection, task: TaskId) -> Result<bool> {
    Ok(header(db, task, Batch::Metadata)?.is_some())
}

pub(super) fn verify_retirement(db: &Connection, task: TaskId, batch: Batch) -> Result<()> {
    if header(db, task, batch)?.is_some_and(|set| !set.retired) {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(super) fn kind(value: ValueRef<'_>) -> Result<SourceKind> {
    match value {
        ValueRef::Text(b"tracker") => Ok(SourceKind::Tracker),
        ValueRef::Text(b"web_seed") => Ok(SourceKind::WebSeed),
        ValueRef::Text(b"http_seed") => Ok(SourceKind::HttpSeed),
        ValueRef::Text(b"explicit_peer") => Ok(SourceKind::ExplicitPeer),
        _ => Err(StoreError::Corrupt),
    }
}

pub(super) fn initial_batch(
    db: &Connection,
    task: TaskId,
) -> Result<ito_ports::sources::TrackerBatch> {
    let Some(initial) = header(db, task, Batch::Initial)?.filter(|h| !h.retired) else {
        return Ok(ito_ports::sources::TrackerBatch::of(None));
    };
    ito_ports::sources::TrackerBatch::new(initial.count.try_into()?, initial.tag)
        .ok_or(StoreError::Corrupt)
}

pub(super) fn entry(row: &rusqlite::Row<'_>, ordinal: usize) -> Result<SealedEntry> {
    let ValueRef::Blob(bytes) = row.get_ref("ciphertext")? else {
        return Err(StoreError::Corrupt);
    };
    if row.get::<_, usize>("ordinal")? != ordinal || bytes.len() > MAX_CIPHERTEXT_BYTES {
        return Err(StoreError::Corrupt);
    }
    let role = kind(row.get_ref("kind")?)?;
    SealedEntry::new(role, row.get("tier")?, bytes.to_vec()).ok_or(StoreError::Corrupt)
}

pub(super) fn load(db: &Connection, task: TaskId, batch: Batch) -> Result<Option<SealedSources>> {
    let Some(header) = header(db, task, batch)? else {
        return Ok(None);
    };
    if header.retired {
        return Ok(None);
    }
    let mut query = db.prepare_cached(match batch {
        Batch::Initial => "SELECT ordinal,kind,tier,ciphertext FROM network_sources WHERE task_id=?1 ORDER BY ordinal",
        Batch::Metadata => "SELECT ordinal,kind,tier,ciphertext FROM metadata_sources WHERE task_id=?1 ORDER BY ordinal",
    })?;
    let mut rows = query.query([task.get()])?;
    let mut entries = Vec::with_capacity(header.count);
    for ordinal in 1..=header.count {
        let row = rows.next()?.ok_or(StoreError::Corrupt)?;
        entries.push(entry(row, ordinal)?);
    }
    SealedSources::new(header.binding, header.tag, entries)
        .map(Some)
        .ok_or(StoreError::Corrupt)
}

// A racing commit may have used fresh nonces. The tag binds the ordered
// canonical set. Compare its public shape too, without reading ciphertext.
pub(crate) fn check_replay(
    db: &Connection,
    task: TaskId,
    proposed: Option<&SealedSources>,
) -> Result<()> {
    let Some(proposed) = proposed else {
        return check_mode(db, task, SourceMode::Plain);
    };
    if proposed.binding().task != task {
        return Err(StoreError::RequestConflict);
    }
    verify(
        db,
        Batch::Initial,
        proposed.binding(),
        proposed.tag(),
        proposed.entries().iter().map(|e| (e.kind(), e.tier())),
    )
}

// Both a delayed commit and an early receipt use the same comparison,
// even after the envelopes have been retired.
pub(super) fn verify(
    db: &Connection,
    batch: Batch,
    binding: SourceBinding,
    tag: &[u8; 32],
    roles: impl ExactSizeIterator<Item = (SourceKind, u16)>,
) -> Result<()> {
    let stored = header(db, binding.task, batch)?.ok_or(StoreError::RequestConflict)?;
    if stored.binding != binding || &stored.tag != tag || stored.count != roles.len() {
        return Err(StoreError::RequestConflict);
    }
    let mut query = db.prepare_cached(match batch {
        Batch::Initial => "SELECT kind,tier FROM network_sources WHERE task_id=?1 ORDER BY ordinal",
        Batch::Metadata => {
            "SELECT kind,tier FROM metadata_sources WHERE task_id=?1 ORDER BY ordinal"
        }
    })?;
    let mut rows = query.query([binding.task.get()])?;
    for (expected, tier) in roles {
        let row = rows.next()?.ok_or(StoreError::Corrupt)?;
        if kind(row.get_ref("kind")?)? != expected || row.get::<_, u16>("tier")? != tier {
            return Err(StoreError::RequestConflict);
        }
    }
    Ok(())
}
