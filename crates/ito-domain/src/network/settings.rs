//! A closed network has no transferable budget. A change between direct
//! and proxy routing must pass through a fully closed network.

mod task;
pub use task::TaskLimits;

use super::{NetworkCapabilities, NetworkCapability};

/// Positive connection count and payload rates representable by the driver.
/// Zero can mean unlimited in native settings and is never a valid limit.
///
/// ```
/// use ito_domain::NetworkLimits;
/// assert!(NetworkLimits::new(1, 1, 0).is_none());
/// ```
/// ```compile_fail
/// use ito_domain::NetworkLimits;
/// assert!(NetworkLimits::new(1, 1, 0).is_none());
/// let _ = NetworkLimits { connections: 1, download: 1, upload: 0 };
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetworkLimits {
    connections: u32,
    download: u32,
    upload: u32,
}

impl NetworkLimits {
    /// Single BT session ceiling shared with the native transport. The disk
    /// applies its own backpressure before each incoming message.
    pub const MAX_SESSION_CONNECTIONS: u32 =
        include!("../../../../limits/bt_session_connections.inc");

    /// Per-direction bytes per second. Leave room in the native signed
    /// quota for a full second of reserve and a half-second distribution.
    /// The stored profile may request more across several sessions.
    pub const MAX_SESSION_RATE: u32 = include!("../../../../limits/bt_session_rate.inc");

    pub(super) fn for_session(self, budget_shares: core::num::NonZeroU8) -> Self {
        // Zero means unlimited in some drivers. A tiny budget admits fewer
        // grants once the aggregate is exhausted.
        let share = |limit: u32| (limit / u32::from(budget_shares.get())).max(1);
        Self {
            connections: share(self.connections).min(Self::MAX_SESSION_CONNECTIONS),
            download: share(self.download).min(Self::MAX_SESSION_RATE),
            upload: share(self.upload).min(Self::MAX_SESSION_RATE),
        }
    }

    /// Bound both transfer directions in bytes per second.
    pub fn new(connections: u32, download: u32, upload: u32) -> Option<Self> {
        if [connections, download, upload]
            .into_iter()
            .any(|value| value == 0 || value > i32::MAX as u32)
        {
            return None;
        }
        Some(Self {
            connections,
            download,
            upload,
        })
    }

    /// Maximum simultaneous connections.
    pub const fn connections(self) -> u32 {
        self.connections
    }

    /// Maximum aggregate download bytes per second.
    pub const fn download(self) -> u32 {
        self.download
    }

    /// Maximum aggregate upload bytes per second.
    pub const fn upload(self) -> u32 {
        self.upload
    }

    fn intersect(self, other: Self) -> Self {
        Self {
            connections: self.connections.min(other.connections),
            download: self.download.min(other.download),
            upload: self.upload.min(other.upload),
        }
    }
}

/// Absolute network settings. Every nonempty request carries finite budgets.
/// Requested capabilities still need an independent eligibility decision.
///
/// ```
/// use ito_domain::{NetworkCapabilities, NetworkLimits, NetworkSettings};
/// let limits = NetworkLimits::new(1, 1, 1).expect("positive");
/// assert!(NetworkSettings::new(NetworkCapabilities::NONE, limits).is_none());
/// ```
/// ```compile_fail
/// use ito_domain::{NetworkCapabilities, NetworkLimits, NetworkSettings};
/// let limits = NetworkLimits::new(1, 1, 1).expect("positive");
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
