//! Retry keys encode only the original window. A later authorization can
//! recover the receipt without choosing or persisting a new request number.

#[cfg(test)]
mod tests;

use crate::{ProfileClient, ProfileError, ProfileId, RequestId, StoreFailure, WindowId};
use ito_ports::acceptance::{Command, Request};
use ito_ports::store::{History, StoreEpoch};
use std::num::NonZeroU64;

/// One issued window per operation. Persist [Self::to_bytes] before submitting
/// and reconstruct from that value after a timeout. Issuing a fresh window
/// means a different request, even for an otherwise identical torrent.
///
/// ```
/// use ito_profile::{ProfileRequest, WindowId};
/// fn restore(window: WindowId) -> Option<ProfileRequest> { ProfileRequest::from_window(window) }
/// ```
/// ```compile_fail
/// use ito_profile::{ProfileRequest, WindowId};
/// fn swap(req: &mut ProfileRequest, window: WindowId) { req.window = window; }
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProfileRequest {
    request_id: RequestId,
    window: WindowId,
}

impl ProfileRequest {
    /// Save these bytes together with the exact operation before submitting.
    /// This representation is stable across restarts. It contains no grant.
    pub fn to_bytes(self) -> [u8; 24] {
        let mut bytes = [0; 24];
        bytes[..8].copy_from_slice(&self.window.history.profile.get().to_be_bytes());
        bytes[8..16].copy_from_slice(&self.window.history.epoch.get().to_be_bytes());
        bytes[16..].copy_from_slice(&self.window.serial.get().to_be_bytes());
        bytes
    }

    /// Recover a previously saved key. Invalid fields return `None`. The
    /// store must still verify the history, principal and original request.
    pub fn from_bytes(bytes: [u8; 24]) -> Option<Self> {
        let profile = ProfileId::new(u64::from_be_bytes(bytes[..8].try_into().ok()?))?;
        let store_epoch = StoreEpoch::new(u64::from_be_bytes(bytes[8..16].try_into().ok()?))?;
        let serial = NonZeroU64::new(u64::from_be_bytes(bytes[16..].try_into().ok()?))?;
        Self::from_window(WindowId {
            history: History {
                profile,
                epoch: store_epoch,
            },
            serial,
        })
    }

    /// Reconstruct the key, retaining the issuing history. The store
    /// independently authenticates the window and its principal.
    pub fn from_window(window: WindowId) -> Option<Self> {
        let store_epoch = i32::try_from(window.history.epoch.get()).ok()?;
        let serial = u32::try_from(window.serial.get()).ok()?;
        let request_id =
            RequestId::new((u64::try_from(store_epoch).ok()? << 32) | u64::from(serial))?;
        Some(Self { request_id, window })
    }

    /// Original request window to persist together with the operation.
    pub fn window(self) -> WindowId {
        self.window
    }

    /// Stable key for receipt lookup under a renewed grant.
    pub fn request_id(self) -> RequestId {
        self.request_id
    }
}

impl ProfileClient {
    pub(super) fn header(
        &self,
        key: ProfileRequest,
        command: Command,
    ) -> Result<Request, ProfileError> {
        if key.window().history != self.scope.history() {
            return Err(StoreFailure::WrongEpoch.into());
        }
        Ok(Request {
            scope: self.scope,
            window: key.window(),
            command,
        })
    }
}
