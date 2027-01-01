//! A task can decline part of its allocation. Unspecified ceilings inherit
//! the positive share, even when the host changes the session count.

use super::NetworkLimits;
use core::num::NonZeroU32;

/// Optional ceilings on one download. Rates are payload bytes per second.
/// An absent field inherits its share. Zero never reaches a native rate setter.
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
    /// Reject zero and integers outside the positive native range.
    pub fn new(
        connections: Option<u32>,
        download: Option<u32>,
        upload: Option<u32>,
    ) -> Option<Self> {
        fn valid(value: Option<u32>) -> Option<Option<NonZeroU32>> {
            match value {
                None => Some(None),
                Some(n) => Some(Some(
                    NonZeroU32::new(n).filter(|v| v.get() <= i32::MAX as u32)?,
                )),
            }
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
        share.intersect(NetworkLimits {
            connections: self.connections().unwrap_or(share.connections),
            download: self.download().unwrap_or(share.download),
            upload: self.upload().unwrap_or(share.upload),
        })
    }
}
