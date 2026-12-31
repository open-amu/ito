//! Rotate authenticated tracker slots without retaining credentials or
//! grants between turns. Only the runtime may authorize an announcement.

mod current;
mod pool;
mod status;
#[cfg(test)]
mod tests;

use crate::{Driver, ProfileError, Shared};
use current::Current;
use ito_domain::{Binding, SourcePrivacy};
use ito_ports::{
    network::{NetworkDriver, TrackerError, TrackerProtocol, TrackerSources},
    sources::{MetadataStore, SourceError, SourceKind, SourceStore},
};
use ito_runtime::{
    AnnounceProgress, Network, NetworkSnapshot, TrackerSlot, TrackerTarget, WorkerError,
};
pub(crate) use pool::Announcers;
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
        // A queued job cannot extend a session lifetime. Stop sees the
        // running entry before the worker can upgrade either reference.
        let shared = Arc::downgrade(shared);
        let driver = Arc::downgrade(driver);
        let policy = policy.clone();
        let status = status.clone();
        self.enqueue(binding.attempt.execution.task, move |cancel, mut cursor| {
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
    let current = || -> Result<bool, ProfileError> {
        if !running() {
            return Ok(false);
        }
        Ok(store.owner_scope(policy.history(), task)? == Some(scope) && running())
    };
    let protocols = |batch: TrackerSources<'_>| -> Result<_, ProfileError> {
        let result = shared
            .vault()
            .and_then(|vault| vault.tracker_protocols(batch));
        if matches!(result, Err(SourceError::KeyUnavailable)) && current()? {
            status.locked();
        }
        Ok(result?)
    };
    let mut slots = Vec::new();
    // Authenticate one batch at a time. No sealed batch survives into the
    // runtime call, which reloads the exact source under its own budget.
    if let Some(batch) = store.load_sources(scope, task)?
        && batch
            .entries()
            .iter()
            .any(|entry| entry.kind() == SourceKind::Tracker)
    {
        for (ordinal, protocol) in protocols(TrackerSources::Initial(&batch))? {
            slots.push((TrackerSlot::Initial(ordinal), protocol));
        }
    }
    if !running() {
        return Ok(());
    }
    if let Some(batch) = store.load_metadata_sources(scope, task)?
        && batch
            .sources()
            .entries()
            .iter()
            .any(|entry| entry.kind() == SourceKind::Tracker)
    {
        for (ordinal, protocol) in protocols(TrackerSources::Metadata(&batch))? {
            slots.push((TrackerSlot::Metadata(ordinal), protocol));
        }
    }
    let private = driver.accepts_network_source(SourcePrivacy::Private);
    if private {
        slots.retain(|(_, protocol)| *protocol == TrackerProtocol::Https);
    }
    if !current()? {
        return Ok(());
    }
    // Authentication can clear a key warning before the transport returns.
    // It cannot clear an earlier announcement failure.
    status.authenticated(&slots);
    if slots.is_empty() {
        return Ok(());
    }
    let index = *cursor % slots.len();
    let (slot, protocol) = slots[index];
    let target = TrackerTarget {
        scope,
        binding,
        slot,
        protocol,
    };
    let vault = shared.vault()?;
    let transport = vault.trackers(&shared.tracker);
    let client = Current {
        transport: &transport,
        closing: &shared.closing,
        cancelled,
    };
    let result = Network::new(store, policy.history(), &shared.scheduler)
        .with_drivers(driver)
        .announce(policy, target, &client, &shared.clock, false);
    if running() {
        // Only tracker responses can update observations. Propagate local
        // failures, especially terminal store errors, without another read.
        if matches!(result, Ok(_) | Err(WorkerError::Tracker(_))) && !current()? {
            return Ok(());
        }
        status.record(slot, &result);
        if rotate(private, &result) {
            *cursor = (index + 1) % slots.len();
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
