//! The host supplies trusted directories and capabilities before opening.
//! No file, socket or key is touched while constructing these options.

pub(crate) mod roots;
#[cfg(test)]
mod tests;

use crate::{
    KeyStore, ProfileError, ProfileId, Resolver, SESSIONS, SourceError, StoreFailure,
    resolver::bootstrap::Bootstrap,
};
use std::{path::PathBuf, sync::Arc, time::Duration};

pub(crate) type Provider = Arc<dyn KeyStore + Send + Sync>;

/// Startup inputs for one local profile. Sourced additions require an
/// accessible key store. On macOS select an unlocked keychain explicitly.
/// Opening a profile or adding a torrent without sources needs no keys.
/// Clones share two system DNS slots, including calls still outstanding
/// after shutdown. Each open starts with a fresh cache.
///
/// ```
/// use ito_profile::ProfileOptions;
/// let options = ProfileOptions::new("tasks.db", "downloads");
/// ```
/// ```compile_fail
/// use ito_profile::ProfileOptions;
/// fn replace(opts: &mut ProfileOptions) { opts.expected = None; }
/// ```
#[derive(Clone)]
pub struct ProfileOptions {
    #[cfg(test)]
    pub(crate) offline_v2: bool,
    pub(crate) wait_budget: Duration,
    pub(crate) database: PathBuf,
    pub(crate) root: PathBuf,
    pub(crate) additional: Vec<PathBuf>,
    pub(crate) expected: Option<ProfileId>,
    pub(crate) first_port: Option<u16>,
    pub(crate) keys: Option<Provider>,
    #[cfg(target_os = "android")]
    pub(crate) android: Option<crate::AndroidContext>,
    pub(crate) resolver: Option<Arc<dyn Resolver>>,
    pub(crate) bootstrap: Bootstrap,
    pub(crate) dns: crate::resolver::Lookups,
}

impl ProfileOptions {
    /// Supply absolute local paths. The save directory must be private
    /// and empty on first registration. Keep the database outside it.
    pub fn new(database: impl Into<PathBuf>, root: impl Into<PathBuf>) -> Self {
        Self {
            #[cfg(test)]
            offline_v2: false,
            wait_budget: Duration::from_secs(10),
            database: database.into(),
            root: root.into(),
            additional: Vec::new(),
            expected: None,
            first_port: None,
            keys: None,
            #[cfg(target_os = "android")]
            android: None,
            resolver: None,
            bootstrap: Bootstrap::default(),
            dns: crate::resolver::Lookups::default(),
        }
    }

    /// Retry definite refusals for this long per call (default ten seconds).
    /// Zero makes one attempt. An explicit timeout replaces this budget.
    /// It cannot interrupt queued or running database work or a file operation.
    /// An unrepresentable deadline fails startup with `OutOfRange`.
    /// Creation and restore may publish a database before failing and never retry.
    pub fn wait_budget(mut self, budget: Duration) -> Self {
        self.wait_budget = budget;
        self
    }

    /// Reject a different profile on open or restore.
    pub fn expected(mut self, profile: ProfileId) -> Self {
        self.expected = Some(profile);
        self
    }

    /// Choose the first port of a consecutive block for this open.
    /// The first is reserved for seeding. Each live download gets one
    /// of the following ports. The block must fit within 1024–65535.
    /// By default the profile ID selects a stable block within 20000–32000.
    /// Choosing ports does not enable listening or authorize networking.
    pub fn listening_port(mut self, first: u16) -> Result<Self, ProfileError> {
        if first < 1024 || first.checked_add(u16::from(SESSIONS.get())).is_none() {
            return Err(StoreFailure::OutOfRange.into());
        }
        self.first_port = Some(first);
        Ok(self)
    }

    /// Enable the Android verifier and default store supplied by the
    /// application. An explicit key provider still takes precedence.
    #[cfg(target_os = "android")]
    pub fn android_context(mut self, context: crate::AndroidContext) -> Self {
        self.android = Some(context);
        self
    }

    /// Replace the platform key store. Keep the same provider, replay key
    /// and every required encryption slot across opens and restores.
    /// The profile chooses and publishes the version for new writes.
    pub fn keys(mut self, store: Arc<dyn KeyStore + Send + Sync>) -> Self {
        self.keys = Some(store);
        self
    }

    /// Replace the two default DHT contacts. Accept 1–16 distinct public IPv4
    /// addresses, bracketed IPv6 addresses or DNS names with explicit ports
    /// (1024–65535). IPv6 requires separate network permission.
    /// No lookup runs until an authorized public download needs DHT.
    /// Supplying contacts does not enable network access.
    pub fn dht_bootstrap(mut self, nodes: &[&str]) -> Result<Self, SourceError> {
        self.bootstrap = Bootstrap::new(nodes)?;
        Ok(self)
    }

    /// Replace system DNS with a host-maintained cache. A lookup must
    /// never block. No miss falls back to the system. This cache supplies
    /// IPv4 only. Use numeric IPv6 bootstrap nodes for IPv6 with this option.
    pub fn resolver(mut self, cache: Arc<dyn Resolver>) -> Self {
        self.resolver = Some(cache);
        self
    }
}
