//! The host supplies trusted directories and capabilities before opening.
//! No file, socket or key is touched while constructing these options.

use crate::{KeyStore, KeyVersion, ProfileId, Resolver};
use std::{path::PathBuf, sync::Arc, time::Duration};

pub(crate) type Provider = Arc<dyn KeyStore + Send + Sync>;

/// Startup inputs for one local profile. Without a key provider only
/// torrents with no discovery endpoints can be admitted. Without a resolver
/// the transport can use literal addresses only.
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
    pub(crate) wait_budget: Duration,
    pub(crate) database: PathBuf,
    pub(crate) root: PathBuf,
    pub(crate) expected: Option<ProfileId>,
    pub(crate) keys: Option<(Provider, KeyVersion)>,
    pub(crate) resolver: Option<Arc<dyn Resolver>>,
}

impl ProfileOptions {
    /// Supply absolute local paths. The save directory must be private
    /// and empty on first registration. Keep the database outside it.
    pub fn new(database: impl Into<PathBuf>, root: impl Into<PathBuf>) -> Self {
        Self {
            wait_budget: Duration::from_secs(10),
            database: database.into(),
            root: root.into(),
            expected: None,
            keys: None,
            resolver: None,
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

    /// Provision the supplied version only on creation. Retain the same
    /// provider and all required older key slots across restores.
    pub fn keys(mut self, store: Arc<dyn KeyStore + Send + Sync>, key_version: KeyVersion) -> Self {
        self.keys = Some((store, key_version));
        self
    }

    /// Supply a host-maintained cache. A lookup must never block on DNS.
    pub fn resolver(mut self, cache: Arc<dyn Resolver>) -> Self {
        self.resolver = Some(cache);
        self
    }
}
