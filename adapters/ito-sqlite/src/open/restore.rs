//! Stage and validate the replacement before displacing any live data.
//! The saved main file marks which journals still need to follow it.

mod archive;
mod displaced;
mod inventory;
pub use inventory::RestoreInventory;

use super::{OpenMode, backup, file, profile::identity, schema};
use crate::{Registration, Result, StoreError, writer};
use ito_ports::store::{ProfileId, StoreEpoch};
use std::path::{Path, PathBuf};

pub(super) fn check_pending(path: &Path) -> Result<()> {
    file::check_vacant(&archive::pending(path))
}

pub(super) fn replace(
    path: &Path,
    source: &Path,
    registration: Registration<'_>,
    now: u64,
    lock: Option<&mut crate::process_lock::Reservation>,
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
    let saved = identity(&db, registration.expected(), true)?;
    schema::check_objects(&db, schema::read_version(&db, true)?)?;
    file::check_integrity(&db)?;
    registration.check_claimed_roots(&db, saved)?;
    let profile = saved.profile;
    let pending = archive::pending(path);
    let _archive_owner = writer::lock(&pending)?;
    let current = if let Some(lock) = lock
        && !archive::present(&pending)?
    {
        displaced::inspect_original(path, profile, registration, |original| {
            // Damaged originals must remain replaceable. Only a complete
            // handoff can support independent verification afterwards.
            if let Ok(inventory) = inventory::capture(path, lock, original, &db, saved) {
                // A released group still participates in the physical
                // survey. Losing it here would consume the only evidence.
                registration.check_inventory(&inventory)?;
                lock.retain_inventory(inventory);
            }
            Ok(())
        })?
    } else {
        displaced::inspect(path, profile, registration)?
    };
    let (previous, unfinished) = match current {
        Some(current) if archive::present(&pending)? => {
            interrupted(path, profile, current.store_epoch, registration)?
        }
        Some(current) => (current.store_epoch, None),
        None => {
            // Move all remaining journals before consulting the displaced epoch.
            archive::resume(path)?;
            let earlier = displaced::inspect(&pending, profile, registration)?;
            (earlier.and_then(|old| old.store_epoch), None)
        }
    };
    let store_epoch = next_epoch(saved.epoch, previous, now)?;
    let mode = OpenMode::Restore {
        profile,
        previous: saved.epoch,
        epoch: store_epoch,
    };
    if current.is_some() || archive::present(&pending)? {
        file::check_vacant(&archive::retained(path, store_epoch))?;
    }
    let mut moving = false;
    let outcome = backup::restore(&db, path, mode, || {
        if current.is_some() {
            moving = true;
            if let Some(destination) = unfinished {
                archive::retain(path, &destination)?;
            }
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

fn interrupted(
    path: &Path,
    profile: ProfileId,
    installed: Option<StoreEpoch>,
    registration: Registration<'_>,
) -> Result<(Option<StoreEpoch>, Option<PathBuf>)> {
    // Publication won but the earlier file was not fully archived.
    if let Some(installed) = installed {
        archive::reunite(path, installed)?;
    }
    let earlier = displaced::inspect(&archive::pending(path), profile, registration)?
        .ok_or(StoreError::Missing)?;
    if let Some(installed) = installed {
        if earlier
            .store_epoch
            .is_some_and(|old| old.get() >= installed.get())
        {
            return Err(StoreError::WrongEpoch);
        }
        return Ok((Some(installed), Some(archive::retained(path, installed))));
    }
    // The active file was damaged after publication. Its actual epoch
    // is unknown but it had to advance past the earlier history.
    let minimum = earlier
        .store_epoch
        .map(|old| {
            old.get()
                .checked_add(1)
                .and_then(StoreEpoch::new)
                .ok_or(StoreError::OutOfRange)
        })
        .transpose()?;
    Ok((minimum, Some(archive::interrupted_name(path)?)))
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
