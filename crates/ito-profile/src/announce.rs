//! Rotate authenticated tracker slots without retaining credentials or
//! grants between turns. Only the runtime may authorize an announcement.

mod current;
mod pool;
mod sites;
mod status;
#[cfg(test)]
mod tests;

use crate::{Driver, ProfileError, Shared};
use current::Current;
use ito_domain::{Binding, SourcePrivacy};
use ito_ports::{
    network::{NetworkDriver, TrackerError, TrackerProtocol},
    sources::SourceError,
    store::StoreFailure,
};
use ito_runtime::{
    AnnounceProgress, Network, NetworkSnapshot, TrackerSlot, TrackerTarget, WorkerError,
};
pub(crate) use pool::Announcers;
pub(crate) use sites::tracker_sites;
pub(crate) use status::{AnnounceResult, AnnounceStatus};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

impl Announcers {
    pub(crate) fn submit(
        &self,
        shared: &Arc<Shared>,
        driver: &Arc<Driver>,
        binding: Binding,
        policy: &NetworkSnapshot,
        status: &Arc<AnnounceStatus>,
    ) -> Result<(), ProfileError> {
        shared.ensure_open()?;
        let task = binding.attempt.execution.task;
        let _edit = shared.exclusive(task)?;
        // A queued job cannot extend a session lifetime. Stop sees the
        // running entry before the worker can upgrade either reference.
        let shared = Arc::downgrade(shared);
        let driver = Arc::downgrade(driver);
        let policy = policy.clone();
        let status = status.clone();
        self.enqueue(task, move |cancel, mut cursor| {
            let (Some(shared), Some(driver)) = (shared.upgrade(), driver.upgrade()) else {
                return cursor;
            };
            let result = announce(
                &shared,
                &driver,
                binding,
                &policy,
                cancel,
                &mut cursor,
                &status,
            );
            if let Err(error) = result
                && Shared::terminal(&error)
            {
                shared.fail(error);
            }
            cursor
        })
    }
}

fn announce(
    shared: &Shared,
    driver: &Driver,
    binding: Binding,
    policy: &NetworkSnapshot,
    cancelled: &AtomicBool,
    cursor: &mut usize,
    status: &AnnounceStatus,
) -> Result<(), ProfileError> {
    let running = || !shared.closing.load(Ordering::Acquire) && !cancelled.load(Ordering::Acquire);
    if !running() {
        return Ok(());
    }
    let store = &*shared.store;
    let task = binding.attempt.execution.task;
    let Some(scope) = store.owner_scope(policy.history(), task)? else {
        return Ok(());
    };
    // Reauthorization need not change the policy or control version.
    // Neither a warning nor a successful lookup may cross that boundary.
    let current = || -> Result<(), ProfileError> {
        if !running() {
            return Err(ProfileError::Cancelled);
        }
        if store.owner_scope(policy.history(), task)? != Some(scope) || !running() {
            return Err(ProfileError::Cancelled);
        }
        Ok(())
    };
    let mut sites = tracker_sites(shared, scope, task, current).inspect_err(|error| {
        if matches!(error, ProfileError::Source(SourceError::KeyUnavailable)) {
            status.locked();
        }
    })?;
    let private = driver.accepts_network_source(SourcePrivacy::Private);
    if private {
        sites
            .slots
            .retain(|(_, site)| site.protocol == TrackerProtocol::Https);
    }
    current()?;
    status.authenticated(
        sites.initial,
        sites.slots.iter().map(|(_, site)| site.protocol),
    );
    let count = sites.slots.len();
    if count == 0 {
        return Ok(());
    }
    let index = *cursor % count;
    let (slot, site) = &sites.slots[index];
    let slot = *slot;
    let selected = match slot {
        TrackerSlot::Initial(position)
            if !private && driver.accepts_network_source(SourcePrivacy::Public) =>
        {
            Some((
                sites.initial.ok_or(StoreFailure::Corrupt)?,
                site.key,
                position,
            ))
        }
        TrackerSlot::Initial(_) | TrackerSlot::Metadata(_) => None,
    };
    let target = TrackerTarget {
        scope,
        binding,
        slot,
        protocol: site.protocol,
    };
    drop(sites);
    let vault = shared.vault()?;
    let transport = vault.trackers(&shared.tracker);
    let client = Current {
        transport: &transport,
        closing: &shared.closing,
        cancelled,
        selected,
    };
    let result = Network::new(store, policy.history(), &shared.scheduler)
        .with_drivers(driver)
        .announce(policy, target, &client, &shared.clock, false);
    if running() {
        // Only tracker responses can update observations. Propagate local
        // failures, especially terminal store errors, without another read.
        if matches!(result, Ok(_) | Err(WorkerError::Tracker(_))) {
            current()?;
        }
        status.record(slot, &result);
        if rotate(private, &result) {
            *cursor = (index + 1) % count;
        }
    }
    result?;
    Ok(())
}

// A private cursor is a hint. The writer independently rejects every
// other slot until failure and a verified withdrawal of the old roster.
fn rotate(private: bool, result: &Result<AnnounceProgress, WorkerError>) -> bool {
    if !private {
        return true;
    }
    let Err(WorkerError::Tracker(error)) = result else {
        return false;
    };
    *error == TrackerError::Forbidden || ito_engine::network::tracker_failed(*error)
}
