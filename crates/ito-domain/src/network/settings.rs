//! A closed network has no transferable budget. A change between direct
//! and proxy routing must pass through a fully closed network.

mod task;
pub use task::TaskLimits;

use super::{NetworkCapabilities, NetworkCapability};
use core::num::NonZeroU32;

/// A finite connection budget with independent optional payload rates.
/// Absence leaves the direction unlimited. An explicit zero is invalid.
///
/// ```
/// use ito_domain::NetworkLimits;
/// assert!(NetworkLimits::new(Some(1), None, Some(0)).is_none());
/// ```
/// ```compile_fail
/// use ito_domain::NetworkLimits;
/// let _ = NetworkLimits { connections: 0, handle_limit: None, download: None, upload: None };
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetworkLimits {
    connections: u32,
    handle_limit: Option<u32>,
    download: Option<NonZeroU32>,
    upload: Option<NonZeroU32>,
}

impl Default for NetworkLimits {
    fn default() -> Self {
        Self {
            connections: Self::DEFAULT_CONNECTIONS,
            handle_limit: None,
            download: None,
            upload: None,
        }
    }
}

impl NetworkLimits {
    /// Connection total when the host supplies only the optional rates.
    pub const DEFAULT_CONNECTIONS: u32 = 500;

    /// Single BT session ceiling shared with the native transport. The disk
    /// applies its own backpressure before each incoming message.
    pub const MAX_SESSION_CONNECTIONS: u32 =
        include!("../../../../limits/bt_session_connections.inc");

    /// Per-direction bytes per second. Leave room in the native signed
    /// quota for a full second of reserve and a half-second distribution.
    /// The stored profile may request more across several sessions.
    pub const MAX_SESSION_RATE: u32 = include!("../../../../limits/bt_session_rate.inc");

    pub(super) fn for_session(self, budget_shares: core::num::NonZeroU8) -> Self {
        // A tiny budget admits fewer grants once the aggregate is exhausted.
        let share = |limit: u32| (limit / u32::from(budget_shares.get())).max(1);
        let rate = |value: NonZeroU32| {
            NonZeroU32::new(share(value.get()).min(Self::MAX_SESSION_RATE))
                .unwrap_or(NonZeroU32::MIN)
        };
        Self {
            connections: share(self.connections()).min(Self::MAX_SESSION_CONNECTIONS),
            handle_limit: None,
            download: self.download.map(rate),
            upload: self.upload.map(rate),
        }
    }

    /// Omit a connection count to use the profile default. Omit either
    /// rate for unlimited payload in that direction. Reject explicit zero.
    pub fn new(
        connections: Option<u32>,
        download: Option<u32>,
        upload: Option<u32>,
    ) -> Option<Self> {
        Some(Self {
            connections: valid(connections)?.map_or(Self::DEFAULT_CONNECTIONS, NonZeroU32::get),
            handle_limit: None,
            download: valid(download)?,
            upload: valid(upload)?,
        })
    }

    /// Maximum usable connections. A handle budget of zero blocks all routes.
    pub fn connections(self) -> u32 {
        self.handle_limit.unwrap_or(self.connections)
    }

    /// Requested total before reserving descriptors for files and the host.
    pub const fn requested_connections(self) -> u32 {
        self.connections
    }

    /// A reduced total means that the process handle budget is binding.
    /// This is profile information. Physical grants have no second ceiling.
    pub const fn handle_limit(self) -> Option<u32> {
        self.handle_limit
    }

    /// Recompute from the original request after a fresh handle survey.
    /// A replacement still requires policy publication and physical readback.
    #[must_use]
    pub fn with_handle_limit(self, available: u32) -> Self {
        Self {
            handle_limit: (available < self.connections).then_some(available),
            ..self
        }
    }

    /// Maximum aggregate download bytes per second, if limited.
    pub fn download(self) -> Option<u32> {
        self.download.map(NonZeroU32::get)
    }

    /// Maximum aggregate upload bytes per second, if limited.
    pub fn upload(self) -> Option<u32> {
        self.upload.map(NonZeroU32::get)
    }

    fn intersect(self, other: Self) -> Self {
        fn smaller(a: Option<NonZeroU32>, b: Option<NonZeroU32>) -> Option<NonZeroU32> {
            match (a, b) {
                (Some(x), Some(y)) => Some(x.min(y)),
                _ => a.or(b),
            }
        }
        let connections = self.connections.min(other.connections);
        let usable = self.connections().min(other.connections());
        Self {
            connections,
            handle_limit: (usable < connections).then_some(usable),
            download: smaller(self.download, other.download),
            upload: smaller(self.upload, other.upload),
        }
    }
}

fn valid(value: Option<u32>) -> Option<Option<NonZeroU32>> {
    match value {
        None => Some(None),
        Some(n) => Some(Some(
            NonZeroU32::new(n).filter(|v| v.get() <= i32::MAX as u32)?,
        )),
    }
}

/// Absolute network settings. Every nonempty request has a finite connection budget.
/// Requested capabilities still need an independent eligibility decision.
///
/// ```
/// use ito_domain::{NetworkCapabilities, NetworkLimits, NetworkSettings};
/// let limits = NetworkLimits::new(Some(1), Some(1), Some(1)).expect("positive");
/// assert!(NetworkSettings::new(NetworkCapabilities::NONE, limits).is_none());
/// ```
/// ```compile_fail
/// use ito_domain::{NetworkCapabilities, NetworkLimits, NetworkSettings};
/// let limits = NetworkLimits::new(Some(1), Some(1), Some(1)).expect("positive");
/// assert!(NetworkSettings::new(NetworkCapabilities::NONE, limits).is_none());
/// let _ = NetworkSettings(Some((NetworkCapabilities::NONE, limits)));
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetworkSettings(Option<(NetworkCapabilities, NetworkLimits)>);

impl NetworkSettings {
    /// No permitted traffic or allocated network resources.
    pub const CLOSED: Self = Self(None);

    /// Reject budgets on an empty capability set. Use [Self::CLOSED] instead.
    pub fn new(capabilities: NetworkCapabilities, limits: NetworkLimits) -> Option<Self> {
        if capabilities == NetworkCapabilities::NONE {
            return None;
        }
        Some(Self(Some((capabilities, limits))))
    }

    /// The complete set covered by these limits.
    pub fn capabilities(self) -> NetworkCapabilities {
        self.0
            .map_or(NetworkCapabilities::NONE, |(features, _)| features)
    }

    /// Closed networks have no usable rate or connection budget.
    pub fn limits(self) -> Option<NetworkLimits> {
        self.0.map(|(_, limits)| limits)
    }

    /// Conservative overlap while a replacement is pending. No direct route
    /// is allowed until a mandatory proxy has been verifiably withdrawn.
    #[must_use]
    pub fn intersect(self, other: Self) -> Self {
        let (Some((left, a)), Some((right, b))) = (self.0, other.0) else {
            return Self::CLOSED;
        };
        if left.contains(NetworkCapability::Proxy) != right.contains(NetworkCapability::Proxy) {
            return Self::CLOSED;
        }
        Self::new(left.intersect(right).viable(), a.intersect(b)).unwrap_or(Self::CLOSED)
    }
}
