//! The process lock precedes every driver registration. Before the first
//! one, failed startup can still return the unused reservation.

#[cfg(test)]
mod tests;

use super::{ManagedProfile, ProfileError, Shared};
use crate::ProfileOptions;
use ito_fs::Root;
use ito_ports::{clock::MonotonicClock, store::StoreFailure};
use ito_runtime::{ElapsedClock, SystemClock};
use ito_sqlite::{ProcessLock, SqliteStore};
use std::{path::Path, sync::Arc, time::Duration};

enum Startup<'a> {
    Create,
    Open {
        clock: &'a dyn MonotonicClock,
        wait: &'a mut dyn FnMut(Duration),
    },
    Restore(&'a Path),
}

impl ManagedProfile {
    /// Create a fresh database and register the private root. A configured
    /// vault is provisioned once. Inspect a failed creation before retrying.
    pub fn create(options: ProfileOptions) -> Result<Self, ProfileError> {
        if options.expected.is_some() {
            return Err(StoreFailure::InvalidPlan.into());
        }
        Self::start(options, Startup::Create)
    }

    /// Open only an existing profile. Reconcile claims with all transport
    /// gates initially closed, regardless of the previous policy.
    /// Retry contention for up to 250 ms before returning Busy. An individual
    /// filesystem or database operation can outlast that retry window.
    pub fn open(options: ProfileOptions) -> Result<Self, ProfileError> {
        Self::start(
            options,
            Startup::Open {
                clock: &ElapsedClock::default(),
                wait: &mut std::thread::sleep,
            },
        )
    }

    /// Preserve the displaced database and activate a separate backup.
    /// Inherited grants are invalid. Complete an independent inventory
    /// with [Self::verify_restore] before expecting new dispatch.
    pub fn restore(options: ProfileOptions, backup: &Path) -> Result<Self, ProfileError> {
        Self::start(options, Startup::Restore(backup))
    }

    fn start(mut options: ProfileOptions, startup: Startup<'_>) -> Result<Self, ProfileError> {
        let tracker = ito_tracker::Client::new(Duration::from_secs(45))
            .map_err(|_| StoreFailure::Unavailable)?
            .with_profile_tls();
        let tracker = match options.resolver.take() {
            Some(resolver) => tracker.with_resolver(resolver),
            None => tracker,
        };
        let announcers = crate::announce::Announcers::new()?;
        let provision = matches!(startup, Startup::Create) && options.keys.is_some();
        let (store, lock, root) = match startup {
            Startup::Restore(path) => register(
                &options,
                ProcessLock::restore(&options.database, path, options.expected, SystemClock)?,
            )?,
            Startup::Create => register(
                &options,
                ProcessLock::create(&options.database, SystemClock)?,
            )?,
            Startup::Open { clock, wait } => open(&options, clock, wait)?,
        };
        let shared = Arc::new(Shared::new(store, lock, root, options, tracker, announcers));
        if provision && let Err(error) = shared.vault().and_then(|vault| Ok(vault.provision()?)) {
            shared.store.close()?;
            shared.lock.cancel_startup()?;
            return Err(error);
        }
        Self::spawn(shared)
    }
}

fn register(
    options: &ProfileOptions,
    (store, lock): (SqliteStore, ProcessLock),
) -> Result<(SqliteStore, ProcessLock, Root), ProfileError> {
    match Root::register(&options.root, store.history().profile) {
        Ok(root) => Ok((store, lock, root)),
        Err(error) => {
            store.close()?;
            lock.cancel_startup()?;
            Err(error.into())
        }
    }
}

// Only opening an existing store can be retried. Creation and restore
// may already have published a new database before the root refuses it.
fn open(
    options: &ProfileOptions,
    clock: &dyn MonotonicClock,
    wait: &mut dyn FnMut(Duration),
) -> Result<(SqliteStore, ProcessLock, Root), ProfileError> {
    const LIMIT: Duration = Duration::from_millis(250);
    let started = clock.elapsed();
    let elapsed = || clock.elapsed().saturating_sub(started);
    let mut delay = Duration::from_millis(10);
    loop {
        let result = ProcessLock::open(&options.database, options.expected, SystemClock)
            .map_err(ProfileError::from)
            .and_then(|pair| register(options, pair));
        if !matches!(result, Err(ProfileError::Storage(StoreFailure::Busy))) {
            return result;
        }
        let remaining = LIMIT.saturating_sub(elapsed());
        if remaining.is_zero() {
            return result;
        }
        wait(delay.min(remaining));
        if elapsed() >= LIMIT {
            return result;
        }
        delay = delay.saturating_mul(2).min(Duration::from_millis(50));
    }
}
