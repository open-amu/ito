//! The process lock precedes every driver registration. Before the first
//! one, failed startup can still return the unused reservation.

#[cfg(test)]
mod tests;

use super::{ManagedProfile, ProfileError, Shared};
use crate::{ProfileId, ProfileOptions, options::roots::OutputRoots};
use ito_ports::{clock::MonotonicClock, store::StoreFailure};
use ito_runtime::{ElapsedClock, SystemClock};
use ito_sqlite::{ProcessLock, Registration, SqliteStore};
use std::{path::Path, sync::Arc, time::Duration};

enum Startup<'a> {
    Create,
    Open {
        clock: &'a dyn MonotonicClock,
        wait: &'a mut dyn FnMut(Duration),
    },
    Restore(&'a Path),
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl ManagedProfile {
    /// Create a fresh database and register the private roots. The first
    /// sourced addition or explicit rotation initializes the keys.
    /// Inspect a failed creation before retrying.
    #[cfg_attr(feature = "bindings", uniffi::constructor)]
    pub fn create(options: ProfileOptions) -> Result<Self, ProfileError> {
        if options.expected.is_some() {
            return Err(StoreFailure::InvalidPlan.into());
        }
        options.validate_roots()?;
        Self::start(options, Startup::Create)
    }

    /// Open only an existing profile. Reconcile claims with all transport
    /// gates initially closed, regardless of the previous policy.
    /// Retry contention within [ProfileOptions::wait_budget]. An individual
    /// filesystem or database operation can outlast that retry window.
    #[cfg_attr(feature = "bindings", uniffi::constructor)]
    pub fn open(options: ProfileOptions) -> Result<Self, ProfileError> {
        Self::start(
            options,
            Startup::Open {
                clock: &ElapsedClock::default(),
                wait: &mut std::thread::sleep,
            },
        )
    }
}

impl ManagedProfile {
    /// Preserve the displaced database and activate a separate backup.
    /// Inherited grants are invalid. Complete an independent inventory
    /// with [Self::verify_restore] before expecting new dispatch.
    pub fn restore(options: ProfileOptions, backup: &Path) -> Result<Self, ProfileError> {
        Self::start(options, Startup::Restore(backup))
    }

    fn start(options: ProfileOptions, startup: Startup<'_>) -> Result<Self, ProfileError> {
        // Refuse an unrepresentable budget before publishing a database
        // that the caller would then be unable to use.
        std::time::Instant::now()
            .checked_add(options.wait_budget)
            .ok_or(StoreFailure::OutOfRange)?;
        let tracker = ito_tracker::Client::new(Duration::from_secs(45))
            .map_err(|_| StoreFailure::Unavailable)?
            .with_profile_tls(
                #[cfg(target_os = "android")]
                options
                    .android
                    .as_ref()
                    .and_then(crate::AndroidContext::trust),
            );
        let announcers = crate::announce::Announcers::new()?;
        let (store, lock, roots) = match startup {
            Startup::Restore(path) => {
                let inspected = options.open_roots()?;
                let expected = inspected.expected();
                let tokens: Vec<_> = inspected.identities().collect();
                let roots = inspected.registered()?;
                let (store, lock) = ProcessLock::restore(
                    &options.database,
                    path,
                    Registration::Downloads {
                        expected,
                        roots: &tokens,
                    },
                    SystemClock,
                )?;
                (store, lock, roots)
            }
            Startup::Create => register(
                ProcessLock::create(&options.database, SystemClock)?,
                |owner| options.create_roots(owner),
            )?,
            Startup::Open { clock, wait } => open(&options, clock, wait)?,
        };
        let shared = Arc::new(Shared::new(
            store, lock, roots, options, tracker, announcers,
        )?);
        Self::spawn(shared)
    }
}

fn register(
    (store, lock): (SqliteStore, ProcessLock),
    finish: impl FnOnce(ProfileId) -> Result<OutputRoots, ProfileError>,
) -> Result<(SqliteStore, ProcessLock, OutputRoots), ProfileError> {
    match finish(store.history().profile) {
        Ok(roots) => Ok((store, lock, roots)),
        Err(error) => {
            store.close()?;
            lock.cancel_startup()?;
            Err(error)
        }
    }
}

// Retry only an ordinary open. Creation can publish before root registration
// fails. Restore checks roots first, but archiving can fail after replacement.
fn open(
    options: &ProfileOptions,
    clock: &dyn MonotonicClock,
    wait: &mut dyn FnMut(Duration),
) -> Result<(SqliteStore, ProcessLock, OutputRoots), ProfileError> {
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
            // Only already sealed directories can satisfy existing claims.
            // Register new empty directories after that check succeeds.
            let inspected = options.open_roots()?;
            let tokens: Vec<_> = inspected.identities().collect();
            let registration = Registration::Downloads {
                expected: inspected.expected(),
                roots: &tokens,
            };
            register(
                ProcessLock::open(&options.database, registration, SystemClock)?,
                |owner| inspected.register(owner),
            )
        },
    )
}
