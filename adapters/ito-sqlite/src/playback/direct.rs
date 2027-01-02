//! Direct grants never substitute an old binding. Completion permits a
//! fresh physical audit and can be withdrawn only under the original grant.

use super::{
    Connection, Manifest, Payload, PlaybackGrant, PlaybackSource, Result, Selection, StoreError,
    Task,
};
use crate::{selection, sources::metainfo};
use ito_domain::{FileSpan, SelectionKey};
use ito_ports::{sources::MetainfoStatus, store::History};

type Group = (Selection, Manifest, Vec<Payload>);

pub(super) fn check_source(db: &Connection, task: &Task, key: SelectionKey) -> Result<()> {
    if task.inherited_coverage() != Some(key) {
        return Err(StoreError::StalePlan);
    }
    let owner = task.execution();
    if !matches!(
        metainfo::status(db, owner.task)?,
        MetainfoStatus::Admitted(_) | MetainfoStatus::Supplied(_)
    ) {
        return Err(StoreError::StalePlan);
    }
    Ok(())
}

// A byte count from another member or an older intact checkpoint cannot
// authorize this span. The seal counts only intersections of whole pieces.
pub(super) fn check_coverage(
    db: &Connection,
    history: History,
    task: &Task,
    file: FileSpan,
) -> Result<()> {
    if task.direct_playback().is_none()
        && !crate::checkpoint::file_progress(db, history, task)?
            .iter()
            .any(|row| row.file_id == file.file_id() && row.verified_bytes == Some(file.length()))
    {
        return Err(StoreError::StalePlan);
    }
    Ok(())
}

pub(super) fn check(
    db: &Connection,
    history: History,
    task: &Task,
    grant: PlaybackGrant,
) -> Result<Group> {
    if grant.source != PlaybackSource::Direct(task.execution())
        || task.control_version() != grant.control_version
    {
        return Err(StoreError::StalePlan);
    }
    check_source(db, task, grant.selection)?;
    let group = selection::inherited_group(db, task)?;
    let choice = &group.0;
    let file = grant.file.file_id();
    if choice
        .files()
        .binary_search_by_key(&file.get(), |id| id.get())
        .is_err()
    {
        return Err(StoreError::Unauthorized);
    }
    if choice
        .manifest()
        .file(file)
        .map_err(|_| StoreError::Corrupt)?
        != grant.file
    {
        return Err(StoreError::StalePlan);
    }
    check_coverage(db, history, task, grant.file)?;
    Ok(group)
}
