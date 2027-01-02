//! A setting can retain a published transport only if every intervening
//! command left the user's network authority intact.

#[cfg(test)]
mod tests;

use crate::{Result, StoreError};
use ito_domain::{ControlVersion, TaskId};
use rusqlite::{Connection, OptionalExtension};

// Use the same version-indexed relation as the network write guard. A
// missing or damaged predecessor never extends an existing transport.
pub(super) fn start(
    db: &Connection,
    task: TaskId,
    version: ControlVersion,
) -> Result<Option<ControlVersion>> {
    db.prepare_cached(
        "SELECT continuous_from FROM task_continuity WHERE task_id=?1 AND control_version=?2",
    )?
    .query_row([task.get(), version.get()], |row| row.get::<_, u64>(0))
    .optional()?
    .map(|from| ControlVersion::new(from).ok_or(StoreError::Corrupt))
    .transpose()
}
