//! Local scheduling advice belongs to a single observation. It is never
//! persisted as authority and cannot revive a previously closed transport.

use core::time::Duration;

/// Why an otherwise eligible writer cannot open a route. On a wakeup,
/// collect fresh evidence and drive again. Expiry is not an opening grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetworkHold {
    /// Remaining monotonic delay after a locally failed opening.
    Cooldown(Duration),
    /// A local listener could not be installed. After a confirmed
    /// closure a direct route without this listener can still open.
    ListenerUnavailable(Duration),
    /// The gateway could not verify this mapping. Once closure is
    /// confirmed, keep the local listener without port forwarding.
    MappingUnavailable(Duration),
    /// Wait for the writer to install a confirmed selection.
    Selection,
    /// A control is in flight or the native transport is still paused.
    Control,
    /// This owner is retiring. Only a replacement can open a new route.
    Shutdown,
    /// Local listener cleanup failed or the gateway did not confirm deletion.
    /// Retire this binding. Before reusing its port, verify any old mapping
    /// was removed or wait for its lease to expire.
    ListenerCleanupFailed,
    /// No reliable owner observation. Inspect driver health before retrying.
    Unavailable,
}

impl NetworkHold {
    /// Schedule one new observation after this delay unless fresh evidence
    /// arrives earlier. None means wait for a selection or lifetime change.
    pub fn retry_after(self) -> Option<Duration> {
        match self {
            Self::Cooldown(remaining)
            | Self::ListenerUnavailable(remaining)
            | Self::MappingUnavailable(remaining) => Some(remaining),
            Self::Control | Self::Unavailable => Some(Duration::from_secs(30)),
            Self::Selection | Self::Shutdown | Self::ListenerCleanupFailed => None,
        }
    }
}
