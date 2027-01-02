//! Each task inherits the divided rates and can set its own connection
//! ceiling up to the transport maximum, subject to the same profile share.

use super::{NetworkLimits, valid};
use core::num::NonZeroU32;

/// Optional ceilings on one download. Rates are payload bytes per second.
/// Missing rates inherit the share. A missing count uses the task default.
///
/// ```
/// use ito_domain::TaskLimits;
/// let limits = TaskLimits::new(None, Some(1024), None).expect("download");
/// assert_eq!(limits.connections(), None);
/// ```
/// ```compile_fail
/// use ito_domain::TaskLimits;
/// let mut limits = TaskLimits::default();
/// limits.download = None;
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TaskLimits {
    connections: Option<NonZeroU32>,
    download: Option<NonZeroU32>,
    upload: Option<NonZeroU32>,
}

impl TaskLimits {
    /// Default peer ceiling when this task has no explicit count.
    pub const DEFAULT_CONNECTIONS: u32 = 100;

    /// Reject zero, more peers than a session can hold and out-of-range rates.
    pub fn new(
        connections: Option<u32>,
        download: Option<u32>,
        upload: Option<u32>,
    ) -> Option<Self> {
        if connections.is_some_and(|n| n > NetworkLimits::MAX_SESSION_CONNECTIONS) {
            return None;
        }
        Some(Self {
            connections: valid(connections)?,
            download: valid(download)?,
            upload: valid(upload)?,
        })
    }

    /// Maximum simultaneous peer connections.
    pub fn connections(self) -> Option<u32> {
        self.connections.map(NonZeroU32::get)
    }

    /// Maximum payload bytes received per second.
    pub fn download(self) -> Option<u32> {
        self.download.map(NonZeroU32::get)
    }

    /// Maximum payload bytes sent per second.
    pub fn upload(self) -> Option<u32> {
        self.upload.map(NonZeroU32::get)
    }

    pub(in crate::network) fn constrain(self, share: NetworkLimits) -> NetworkLimits {
        let bounded = |rate: NonZeroU32| {
            rate.min(NonZeroU32::new(NetworkLimits::MAX_SESSION_RATE).unwrap_or(NonZeroU32::MIN))
        };
        share.intersect(NetworkLimits {
            connections: self.connections().unwrap_or(Self::DEFAULT_CONNECTIONS),
            handle_limit: None,
            download: self.download.map(bounded),
            upload: self.upload.map(bounded),
        })
    }
}
