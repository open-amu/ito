//! The latest edit replaces the initial announcement batch. Creation
//! replay still compares the original envelopes, even after release.

mod edit;
pub(crate) use edit::edit_trackers;
#[cfg(test)]
mod tests;

use super::{Batch, encode, read};
use crate::{Result, StoreError, columns, projection::settings};
use ito_domain::{SourceId, TaskId};
use ito_ports::{
    acceptance::TaskSetting,
    sources::{SealedEntry, SealedSources, SourceBinding, TrackerBatch},
    store::ProfileId,
};
use rusqlite::{Connection, Row};
use sha2::{Digest, Sha256};

struct Edit {
    binding: SourceBinding,
    version: u64,
    batch: TrackerBatch,
    digest: [u8; 32],
    retired: bool,
}

impl Edit {
    fn parse(row: &Row<'_>) -> Result<Self> {
        let TaskSetting::Trackers(batch) = settings::read(row)? else {
            return Err(StoreError::Corrupt);
        };
        Ok(Self {
            binding: SourceBinding {
                profile: ProfileId::new(row.get("profile_id")?).ok_or(StoreError::Corrupt)?,
                task: TaskId::new(row.get("task_id")?).ok_or(StoreError::Corrupt)?,
                source: SourceId::new(row.get("source_id")?).ok_or(StoreError::Corrupt)?,
            },
            version: row.get("control_version")?,
            batch,
            digest: columns::fixed(row, "digest")?,
            retired: row.get("retired")?,
        })
    }

    // Detect damaged stored bytes and role changes without vault access.
    // The vault still authenticates each envelope before any network use.
    fn proof(&self, ordinal: u16, entry: &SealedEntry) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(b"ito/tracker-source/1");
        hash.update(self.digest);
        hash.update(self.binding.source.get().to_be_bytes());
        hash.update(ordinal.to_be_bytes());
        hash.update(encode(entry.kind()).as_bytes());
        hash.update(entry.tier().to_be_bytes());
        hash.update(entry.ciphertext());
        hash.finalize().into()
    }

    fn scan(
        &self,
        db: &Connection,
        mut visit: impl FnMut(SealedEntry) -> Result<()>,
    ) -> Result<()> {
        let mut query = db.prepare_cached(
            "SELECT ordinal,kind,tier,digest,ciphertext FROM tracker_sources
              WHERE task_id=?1 AND control_version=?2 ORDER BY ordinal",
        )?;
        let mut rows = query.query([self.binding.task.get(), self.version])?;
        let count = if self.retired { 0 } else { self.batch.count() };
        for ordinal in 1..=count {
            let row = rows.next()?.ok_or(StoreError::Corrupt)?;
            let entry = read::entry(row, usize::from(ordinal))?;
            if self.proof(ordinal, &entry) != columns::fixed(row, "digest")? {
                return Err(StoreError::Corrupt);
            }
            visit(entry)?;
        }
        if rows.next()?.is_some() {
            return Err(StoreError::Corrupt);
        }
        Ok(())
    }
}

fn latest(db: &Connection, task: TaskId) -> Result<Option<Edit>> {
    let mut query = db.prepare_cached("SELECT * FROM tracker_source_inventory WHERE task_id=?1")?;
    let mut rows = query.query([task.get()])?;
    if let Some(row) = rows.next()? {
        if row.get::<_, Option<bool>>("complete")? != Some(true) {
            return Err(StoreError::Corrupt);
        }
        return Edit::parse(row).map(Some);
    }
    if db
        .prepare_cached("SELECT 1 FROM tracker_sources WHERE task_id=?1")?
        .exists([task.get()])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(None)
}

pub(crate) fn tracker_batch(db: &Connection, task: TaskId) -> Result<TrackerBatch> {
    match latest(db, task)? {
        Some(edit) if edit.retired => Ok(TrackerBatch::of(None)),
        Some(edit) => Ok(edit.batch),
        None => read::initial_batch(db, task),
    }
}

pub(super) fn load(db: &Connection, task: TaskId) -> Result<Option<SealedSources>> {
    let Some(edit) = latest(db, task)? else {
        return read::load(db, task, Batch::Initial);
    };
    if edit.retired || edit.batch.count() == 0 {
        return Ok(None);
    }
    let mut entries = Vec::with_capacity(usize::from(edit.batch.count()));
    edit.scan(db, |entry| {
        entries.push(entry);
        Ok(())
    })?;
    SealedSources::new(edit.binding, *edit.batch.tag(), entries)
        .map(Some)
        .ok_or(StoreError::Corrupt)
}

pub(super) fn retire(db: &Connection, task: TaskId) -> Result<()> {
    let removed = db.execute("DELETE FROM tracker_sources WHERE task_id=?1", [task.get()])?;
    if latest(db, task)?.map_or(0, |edit| usize::from(edit.batch.count())) != removed {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(crate) fn validate_edits(db: &Connection) -> Result<()> {
    if db
        .prepare(
            "SELECT 1 FROM tracker_sources s WHERE NOT EXISTS (
            SELECT 1 FROM task_edits e WHERE e.task_id=s.task_id
              AND e.control_version=s.control_version AND e.kind='trackers')",
        )?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    let mut query = db.prepare("SELECT * FROM tracker_source_inventory")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, Option<bool>>("complete")? != Some(true) {
            return Err(StoreError::Corrupt);
        }
        Edit::parse(row)?.scan(db, |_| Ok(()))?;
    }
    Ok(())
}
