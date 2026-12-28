//! Rotate authenticated tracker slots without retaining credentials or
//! grants between turns. Only the runtime may authorize an announcement.

mod current;
mod pool;
mod status;

use crate::{Driver, ProfileError, Shared};
use current::Current;
use ito_domain::Binding;
use ito_ports::{
    network::TrackerSources,
    sources::{MetadataStore, SourceError, SourceKind, SourceStore},
};
use ito_runtime::{AnnounceProgress, Network, NetworkSnapshot, TrackerSlot, TrackerTarget};
pub(crate) use pool::Announcers;
pub(crate) use status::AnnounceStatus;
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
            if let Err(error) = result {
                if Shared::terminal(&error) {
                    shared.fail(error);
                } else if matches!(error, ProfileError::Source(SourceError::KeyUnavailable))
                    && !shared.closing.load(Ordering::Acquire)
                    && !cancel.load(Ordering::Acquire)
                {
                    status.locked();
                }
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
    let mut slots = Vec::new();
    // Authenticate one batch at a time. No sealed batch survives into the
    // runtime call, which reloads the exact source under its own budget.
    if let Some(batch) = store.load_sources(scope, task)?
        && batch
            .entries()
            .iter()
            .any(|entry| entry.kind() == SourceKind::Tracker)
    {
        let vault = shared.vault()?;
        for (ordinal, protocol) in vault.tracker_protocols(TrackerSources::Initial(&batch))? {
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
        let vault = shared.vault()?;
        for (ordinal, protocol) in vault.tracker_protocols(TrackerSources::Metadata(&batch))? {
            slots.push((TrackerSlot::Metadata(ordinal), protocol));
        }
    }
    if slots.is_empty() || !running() {
        return Ok(());
    }
    // Authentication can clear a key warning before the transport returns.
    // It cannot clear an earlier announcement failure.
    status.authenticated();
    // A disabled, failing or deferred slot must not starve the next one.
    // Network::announce owns the per-slot interval and retry schedule.
    let index = *cursor % slots.len();
    let (slot, protocol) = slots[index];
    *cursor = (index + 1) % slots.len();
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
        status.record(slot, &result);
    }
    result?;
    Ok(())
}
