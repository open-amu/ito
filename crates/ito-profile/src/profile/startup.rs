//! The process lock precedes every driver registration. Before the first
//! one, failed startup can still return the unused reservation.

use super::{ManagedProfile, ProfileError, Shared};
use crate::ProfileOptions;
use ito_fs::Root;
use ito_ports::store::StoreFailure;
use ito_runtime::SystemClock;
use ito_sqlite::ProcessLock;
use std::{path::Path, sync::Arc, time::Duration};

enum Startup<'a> {
    Create,
    Open,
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
    pub fn open(options: ProfileOptions) -> Result<Self, ProfileError> {
        Self::start(options, Startup::Open)
    }

    /// Preserve the displaced database and activate a separate backup.
    /// Inherited grants are invalid. Complete an independent inventory
    /// with [Self::verify_restore] before expecting new dispatch.
    pub fn restore(options: ProfileOptions, backup: &Path) -> Result<Self, ProfileError> {
        Self::start(options, Startup::Restore(backup))
    }

    fn start(mut options: ProfileOptions, startup: Startup<'_>) -> Result<Self, ProfileError> {
        let tracker = ito_tracker::Client::new(Duration::from_secs(45))
            .map_err(|_| StoreFailure::Unavailable)?;
        // The desktop host owns platform trust. Android needs an explicit
        // application context and cannot infer that grant at startup.
        #[cfg(not(target_os = "android"))]
        let tracker = tracker
            .with_platform_tls()
            .map_err(|_| StoreFailure::Unavailable)?;
        let tracker = match options.resolver.take() {
            Some(resolver) => tracker.with_resolver(resolver),
            None => tracker,
        };
        let announcers = crate::announce::Announcers::new()?;
        let (store, lock) = match startup {
            Startup::Restore(path) => {
                ProcessLock::restore(&options.database, path, options.expected, SystemClock)?
            }
            Startup::Create => ProcessLock::create(&options.database, SystemClock)?,
            Startup::Open => ProcessLock::open(&options.database, options.expected, SystemClock)?,
        };
        let root = match Root::register(&options.root, store.history().profile) {
            Ok(root) => root,
            Err(error) => {
                store.close()?;
                lock.cancel_startup()?;
                return Err(error.into());
            }
        };
        let provision = matches!(startup, Startup::Create) && options.keys.is_some();
        let shared = Arc::new(Shared::new(store, lock, root, options, tracker, announcers));
        if provision && let Err(error) = shared.vault().and_then(|vault| Ok(vault.provision()?)) {
            shared.store.close()?;
            shared.lock.cancel_startup()?;
            return Err(error);
        }
        Self::spawn(shared)
    }
}
