//! One successful decision per open profile. Hold the mutex only while
//! copying a value. Neither a database operation nor a lease lives here.

use crate::{Result, StoreError, writer::Writer};
use ito_domain::{FileId, SelectionKey, TaskId};
use ito_ports::{acceptance::Scope, playback::PlaybackGrant};
use rusqlite::Connection;
use std::sync::Mutex;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Version {
    writer: u64,
    reader: i64,
}

impl Version {
    pub(super) fn read(db: &Connection, writer: &Writer) -> Result<Option<Self>> {
        let Some(before) = writer.idle_generation() else {
            return Ok(None);
        };
        // On the sole read-only connection this opens the same read
        // snapshot used by the fallback. It also observes independent
        // commits that never passed through our writer queue.
        let reader = db
            .prepare_cached("PRAGMA main.data_version")?
            .query_row([], |row| row.get(0))?;
        Ok((writer.idle_generation() == Some(before)).then_some(Self {
            writer: before,
            reader,
        }))
    }
}

#[derive(Default)]
pub(crate) struct Decision(Mutex<Option<(Version, Scope, PlaybackGrant)>>);

impl Decision {
    pub(super) fn lookup(
        &self,
        version: Version,
        scope: Scope,
        task: TaskId,
        selection: SelectionKey,
        file: FileId,
    ) -> Result<Option<PlaybackGrant>> {
        let saved = *self.0.lock().map_err(|_| StoreError::Closed)?;
        let Some((stamp, owner, grant)) = saved else {
            return Ok(None);
        };
        // PlaybackStore::recheck_playback still compares the entire
        // grant, including writer, control version and file coordinates.
        Ok((stamp == version
            && owner == scope
            && grant.binding.attempt.execution.task == task
            && grant.selection == selection
            && grant.file.file_id() == file)
            .then_some(grant))
    }

    pub(super) fn remember(
        &self,
        version: Version,
        scope: Scope,
        grant: PlaybackGrant,
        writer: &Writer,
    ) -> Result<()> {
        let mut saved = self.0.lock().map_err(|_| StoreError::Closed)?;
        if writer.idle_generation() == Some(version.writer) {
            *saved = Some((version, scope, grant));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
