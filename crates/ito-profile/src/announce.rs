//! Rotate authenticated tracker slots without retaining credentials or
//! grants between turns. Only the runtime may authorize an announcement.

mod current;
mod pool;

use crate::{Driver, ProfileError, Shared};
use current::Current;
use ito_domain::Binding;
use ito_ports::{
    network::{TrackerError, TrackerSources},
    sources::{MetadataStore, SourceError, SourceKind, SourceStore},
};
use ito_runtime::{Network, NetworkSnapshot, TrackerSlot, TrackerTarget, WorkerError};
pub(crate) use pool::Announcers;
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
        locked: &Arc<AtomicBool>,
    ) -> Result<(), ProfileError> {
        shared.ensure_open()?;
        // A queued job cannot extend a session lifetime. Stop sees the
        // running entry before the worker can upgrade either reference.
        let shared = Arc::downgrade(shared);
        let driver = Arc::downgrade(driver);
        let policy = policy.clone();
        let locked = locked.clone();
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
                &locked,
            );
            if let Err(error) = result {
                if Shared::terminal(&error) {
                    shared.fail(error);
                } else if matches!(
                    error,
                    ProfileError::Source(SourceError::KeyUnavailable)
                        | ProfileError::Worker(WorkerError::Tracker(TrackerError::KeyUnavailable))
                ) {
                    locked.store(true, Ordering::Release);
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
    locked: &AtomicBool,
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
    // All tracker batches can now be read. Do not make the caller wait
    // for a slow endpoint before seeing that the keys are available.
    locked.store(false, Ordering::Release);
    if slots.is_empty() || !running() {
        return Ok(());
    }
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
    Network::new(store, policy.history(), &shared.scheduler)
        .with_drivers(driver)
        .announce(policy, target, &client, &shared.clock, false)?;
    Ok(())
}
