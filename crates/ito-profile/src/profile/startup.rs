//! The process lock precedes every driver registration. Before the first
//! one, failed startup can still return the unused reservation.

#[cfg(test)]
mod tests;

use super::{ManagedProfile, ProfileError, Shared};
use crate::ProfileOptions;
use ito_fs::Root;
use ito_ports::{clock::MonotonicClock, files::FileRoot, store::StoreFailure};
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
    /// Retry contention within [ProfileOptions::wait_budget]. An individual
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
        // Refuse an unrepresentable budget before publishing a database
        // that the caller would then be unable to use.
        std::time::Instant::now()
            .checked_add(options.wait_budget)
            .ok_or(StoreFailure::OutOfRange)?;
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
            Startup::Restore(path) => {
                let root = existing(&options)?.ok_or(StoreFailure::Unauthorized)?;
                let (store, lock) = ProcessLock::restore(
                    &options.database,
                    path,
                    Some(root.profile()),
                    SystemClock,
                )?;
                (store, lock, root)
            }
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

fn existing(options: &ProfileOptions) -> Result<Option<Root>, ProfileError> {
    let root = match Root::open_downloads(&options.root) {
        Ok(Some(root)) => root,
        Ok(None) => return Ok(None),
        Err(StoreFailure::InvalidPlan) => return Err(ProfileError::UnsupportedLayout),
        Err(error) => return Err(error.into()),
    };
    if options.expected.is_some_and(|id| id != root.profile()) {
        return Err(StoreFailure::Unauthorized.into());
    }
    Ok(Some(root))
}

fn register(
    options: &ProfileOptions,
    (store, lock): (SqliteStore, ProcessLock),
) -> Result<(SqliteStore, ProcessLock, Root), ProfileError> {
    match Root::register_downloads(&options.root, store.history().profile) {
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
    let started = clock.elapsed();
    crate::shared::retry(
        || {
            options
                .wait_budget
                .saturating_sub(clock.elapsed().saturating_sub(started))
        },
        |delay| {
            wait(delay);
            Ok(())
        },
        || {
            use ito_ports::recovery::RecoveryStore;
            let root = existing(options)?;
            let expected = root.as_ref().map(FileRoot::profile).or(options.expected);
            let (store, lock) = ProcessLock::open(&options.database, expected, SystemClock)?;
            if let Some(root) = root {
                return Ok((store, lock, root));
            }
            // Creation may have published the database before root registration
            // failed. Never replace a missing root while a task can own files.
            match store.recovery_page(store.history(), None, std::num::NonZeroU16::MIN) {
                Ok(ids) if ids.is_empty() => register(options, (store, lock)),
                result => {
                    store.close()?;
                    lock.cancel_startup()?;
                    Err(result.err().unwrap_or(StoreFailure::Unauthorized).into())
                }
            }
        },
    )
}
