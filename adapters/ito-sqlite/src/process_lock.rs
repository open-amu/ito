//! Only a host whose backends die with its process can attest their exit
//! this way. The database lock has a shorter, independent lifetime.

mod authority;
mod close;
mod file;
mod registration;
mod survey;
#[cfg(test)]
mod tests;

use crate::{Result, SqliteStore, StoreError, open::Startup};
use ito_domain::Session;
use ito_ports::{clock::Clock, store::History};
use std::{
    path::Path,
    process,
    sync::{Arc, Mutex, PoisonError},
};

pub(super) use authority::Authority;
pub use authority::{ExitReview, HolderStart};
#[cfg(test)]
pub(crate) use file::cut;
pub(crate) use file::{Reservation, reserve};
pub use registration::Registration;

// Losing coverage is part of the transaction that admits an ordinary
// host or retains a shutdown-certified writer, even if the sidecar is gone.
pub(crate) fn clear(db: &rusqlite::Connection) -> Result<()> {
    if db.execute("UPDATE process_lock SET mark=NULL WHERE singleton=1", [])? != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

/// Open a private local database before registering any in-process backend.
/// Register each session before constructing its driver. Retire it only
/// after joining all calls, threads and handles. External or independently
/// surviving backends must use the ordinary [`SqliteStore`] entry instead.
///
/// The owner holds a separate file and up to [`Session::MAX_DOWNLOADS`]
/// active writer registrations. Read-only seeding uses none.
/// [`Self::close`] releases it after certified shutdown. Dropping a live
/// guard leaves the descriptor with the kernel until process exit. A forked
/// child must close inherited descriptors without unlocking them.
///
/// ```
/// use ito_sqlite::ProcessLock;
/// fn retire(lock: &ProcessLock) { let _ = lock.close(); }
/// ```
/// ```compile_fail
/// use ito_sqlite::ProcessLock;
/// fn forge(lock: &mut ProcessLock) { lock.owner_pid = std::process::id(); }
/// ```
pub struct ProcessLock {
    history: History,
    owner_pid: u32,
    held: Arc<Mutex<Option<Owner>>>,
}

struct Owner {
    file: Arc<file::Reservation>,
    prior: survey::Prior,
    active: Vec<Session>,
    registered: bool,
    store: Store,
}

enum Store {
    Open,
    Closed,
    Certified,
}

impl ProcessLock {
    /// Exclusively create a profile and its process-lifetime lock.
    /// Inspect a failed reservation before retrying.
    pub fn create(
        path: &Path,
        clock: impl Clock + Send + Sync + 'static,
    ) -> Result<(SqliteStore, Self)> {
        Self::start(path, Startup::create()?, clock)
    }

    /// Open an existing profile. Contention returns [`StoreError::Busy`].
    /// A missing or replaced lock starts coverage after the last execution.
    /// With [Registration::Downloads], a missing claimed root is refused
    /// before the clean marker or original process observation is consumed.
    pub fn open<'a>(
        path: &Path,
        expected: impl Into<Registration<'a>>,
        clock: impl Clock + Send + Sync + 'static,
    ) -> Result<(SqliteStore, Self)> {
        Self::start(path, Startup::Open(expected.into()), clock)
    }

    /// Restore a separate backup with a new storage epoch. No inherited
    /// execution is covered. After interruption inspect the destination first.
    /// [Registration::Downloads] must cover the backup and readable
    /// displaced claims, plus every group in a captured restore inventory.
    pub fn restore<'a>(
        path: &Path,
        backup: &Path,
        expected: impl Into<Registration<'a>>,
        clock: impl Clock + Send + Sync + 'static,
    ) -> Result<(SqliteStore, Self)> {
        Self::start(
            path,
            Startup::Restore {
                backup,
                registration: expected.into(),
            },
            clock,
        )
    }

    fn start(
        path: &Path,
        startup: Startup<'_>,
        clock: impl Clock + Send + Sync + 'static,
    ) -> Result<(SqliteStore, Self)> {
        let (store, lock) = SqliteStore::start(path, startup, clock, true)?;
        Ok((store, lock.ok_or(StoreError::Configuration)?))
    }

    /// Whether the in-process exit survey is enabled on this target.
    /// Each proof still needs a stable volume and an independent lock conflict.
    /// Other targets can open a profile but cannot attest an exit here.
    pub const fn is_supported() -> bool {
        cfg!(any(
            all(windows, target_arch = "x86_64"),
            all(target_os = "macos", target_arch = "aarch64"),
            all(
                target_os = "linux",
                any(target_arch = "aarch64", target_arch = "x86_64")
            )
        ))
    }

    /// Reserve a writer. Retry Busy after retirement. Even failed construction
    /// or retirement cannot restore exit-proof eligibility on this open.
    pub fn register(&self, session: Session) -> Result<()> {
        self.check()?;
        self.with_owner(|owner| {
            if !matches!(owner.store, Store::Open) {
                return Err(StoreError::Closed);
            }
            if owner.active.len() >= usize::from(Session::MAX_DOWNLOADS.get())
                || owner.active.contains(&session)
            {
                return Err(StoreError::Busy);
            }
            owner.prior.exclude(session);
            owner.registered = true;
            owner.active.push(session);
            Ok(())
        })
    }

    /// Confirm that this exact session was joined or definitively failed
    /// before construction. Keep the reservation on any uncertainty.
    pub fn retire(&self, session: Session) -> Result<()> {
        self.with_owner(|owner| {
            let slot = owner
                .active
                .iter()
                .position(|&live| live == session)
                .ok_or(StoreError::UnmatchedBinding)?;
            owner.active.swap_remove(slot);
            Ok(())
        })
    }

    /// Verify that the owner and its qualified lock file are still intact.
    /// On failure stop all sessions and never certify a clean shutdown.
    pub fn check(&self) -> Result<()> {
        self.with_owner(|owner| Ok(Arc::clone(&owner.file)))?
            .check()
    }

    fn check_process(&self) -> Result<()> {
        // A PID only excludes use of the inherited Rust value after fork.
        if self.owner_pid != process::id() {
            return Err(StoreError::Unauthorized);
        }
        Ok(())
    }

    fn with_owner<T>(&self, action: impl FnOnce(&mut Owner) -> Result<T>) -> Result<T> {
        self.check_process()?;
        let mut held = self.held.lock().map_err(|_| StoreError::Closed)?;
        action(held.as_mut().ok_or(StoreError::Closed)?)
    }
}

impl Drop for ProcessLock {
    fn drop(&mut self) {
        if self.owner_pid == process::id() {
            let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(owner) = held.take() {
                owner.file.retain_until_exit();
            }
        }
    }
}
