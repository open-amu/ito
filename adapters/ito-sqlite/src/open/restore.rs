//! Stage and validate the replacement before displacing any live data.
//! The saved main file marks which journals still need to follow it.

mod archive;

use super::{OpenMode, backup, file, profile::identity, schema};
use crate::{Result, StoreError, writer};
use ito_ports::store::{History, ProfileId, StoreEpoch};
use std::path::Path;

pub(super) fn check_pending(path: &Path) -> Result<()> {
    file::check_vacant(&archive::pending(path))
}

pub(super) fn replace(
    path: &Path,
    source: &Path,
    expected: Option<ProfileId>,
    now: u64,
) -> Result<OpenMode> {
    let source = file::local_path(source)?;
    if source == path {
        return Err(StoreError::Configuration);
    }
    // An explicit host could otherwise activate the source in place.
    let _source_owner = writer::lock(&source)?;
    let db = file::read_only(&source)?;
    let saved = identity(&db, expected, true)?;
    let profile = saved.profile;
    let pending = archive::pending(path);
    let _archive_owner = writer::lock(&pending)?;
    let current = current_history(path, profile)?;
    let displaced = if let Some(current) = current {
        // Publication won, but the last rename of the old database
        // may not have happened before process death.
        if archive::reunite(path, current.epoch)? {
            let earlier = current_history(&pending, profile)?.ok_or(StoreError::Missing)?;
            if earlier.epoch.get() >= current.epoch.get() {
                return Err(StoreError::WrongEpoch);
            }
            archive::finish(path, current.epoch)?;
        }
        Some(current)
    } else {
        // Move all remaining journals before consulting the displaced epoch.
        archive::resume(path)?;
        current_history(&pending, profile)?
    };
    let store_epoch = next_epoch(saved.epoch, displaced, now)?;
    let mode = OpenMode::Restore {
        profile,
        previous: saved.epoch,
        epoch: store_epoch,
    };
    let schema_version = schema::preflight(&db, mode)?;
    schema::check_objects(&db, schema_version)?;
    file::check_integrity(&db)?;
    if displaced.is_some() {
        file::check_vacant(&archive::retained(path, store_epoch))?;
    }
    let mut moving = false;
    let outcome = backup::restore(&db, path, mode, || {
        if current.is_some() {
            moving = true;
            archive::preserve(path)?;
        }
        Ok(())
    });
    outcome.map_err(|error| {
        if moving {
            StoreError::OutcomeUnknown
        } else {
            error
        }
    })?;
    // The new database is already visible. An error here cannot be
    // reported as a rolled-back replacement.
    archive::finish(path, store_epoch).map_err(|_| StoreError::OutcomeUnknown)?;
    Ok(OpenMode::Existing {
        profile,
        epoch: store_epoch,
    })
}

fn current_history(path: &Path, profile: ProfileId) -> Result<Option<History>> {
    match file::read_only(path) {
        Ok(db) => identity(&db, Some(profile), false).map(Some),
        Err(StoreError::Missing) => Ok(None),
        Err(error) => Err(error),
    }
}

fn next_epoch(saved: StoreEpoch, displaced: Option<History>, now: u64) -> Result<StoreEpoch> {
    // UTC 2026-01-01. A regressed clock cannot lower either durable floor.
    let minutes = now.saturating_sub(1_767_225_600) / 60;
    let previous = displaced.map_or(0, |history| history.epoch.get());
    saved
        .get()
        .max(previous)
        .max(minutes)
        .checked_add(1)
        .filter(|&next| i32::try_from(next).is_ok())
        .and_then(StoreEpoch::new)
        .ok_or(StoreError::OutOfRange)
}
