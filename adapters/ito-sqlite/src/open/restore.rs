//! Stage and validate the replacement before displacing any live data.
//! The saved main file marks which journals still need to follow it.

mod archive;
mod displaced;

use super::{OpenMode, backup, file, profile::identity, schema};
use crate::{Result, StoreError, writer};
use ito_ports::store::{ProfileId, StoreEpoch};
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
    // Windows checks these through the pinned parent in file::read_only.
    #[cfg(not(windows))]
    archive::check_journals(&source)?;
    let db = file::read_only(&source)?;
    let saved = identity(&db, expected, true)?;
    schema::check_objects(&db, schema::read_version(&db, true)?)?;
    file::check_integrity(&db)?;
    let profile = saved.profile;
    let pending = archive::pending(path);
    let _archive_owner = writer::lock(&pending)?;
    let current = displaced::inspect(path, profile)?;
    let displaced = if let Some(current) = current {
        // Publication won, but the last rename of the old database
        // may not have happened before process death.
        if archive::present(&pending)? {
            let installed = current.store_epoch.ok_or(StoreError::WrongEpoch)?;
            archive::reunite(path, installed)?;
            let earlier = displaced::inspect(&pending, profile)?.ok_or(StoreError::Missing)?;
            if earlier
                .store_epoch
                .is_some_and(|old| old.get() >= installed.get())
            {
                return Err(StoreError::WrongEpoch);
            }
            archive::finish(path, installed)?;
        }
        Some(current)
    } else {
        // Move all remaining journals before consulting the displaced epoch.
        archive::resume(path)?;
        displaced::inspect(&pending, profile)?
    };
    let store_epoch = next_epoch(saved.epoch, displaced.and_then(|old| old.store_epoch), now)?;
    let mode = OpenMode::Restore {
        profile,
        previous: saved.epoch,
        epoch: store_epoch,
    };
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

fn next_epoch(saved: StoreEpoch, displaced: Option<StoreEpoch>, now: u64) -> Result<StoreEpoch> {
    // UTC 2026-01-01. A regressed clock cannot lower either durable floor.
    let minutes = now.saturating_sub(1_767_225_600) / 60;
    let previous = displaced.map_or(0, StoreEpoch::get);
    saved
        .get()
        .max(previous)
        .max(minutes)
        .checked_add(1)
        .filter(|&next| i32::try_from(next).is_ok())
        .and_then(StoreEpoch::new)
        .ok_or(StoreError::OutOfRange)
}
