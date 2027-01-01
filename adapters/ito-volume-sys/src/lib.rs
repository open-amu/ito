//! Host lock handoff, registered volume queries and Darwin writeback.
#![cfg(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    windows
))]

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod darwin;
#[cfg(unix)]
mod host_lock;
#[cfg(unix)]
pub use host_lock::HostLock;
#[cfg(any(target_os = "linux", target_os = "android"))]
mod linux;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;

use std::{fs::File, io, num::NonZeroU64};

#[cfg(target_os = "linux")]
pub use linux::disk::{DiskIdentity, disk_identity};

/// Ask Darwin to start writing dirty data on this open file. The call can
/// take time and success does not promise completion or durability. Keep
/// the normal sync and close operations. No handle is retained.
///
/// On Unsupported, keep buffered writes. Treat other errors as uncertain
/// file state and reconcile before retrying the affected write.
#[cfg(target_os = "macos")]
pub fn request_writeback(file: &File) -> io::Result<()> {
    darwin::writeback::request(file)
}

/// A filesystem identity and, for Btrfs, the inode namespace.
/// A copied volume can share an identity. Check the root's ownership seal too.
///
/// ```
/// use ito_volume_sys::VolumeId;
/// fn inspect(volume: VolumeId) { let _ = volume.uuid(); }
/// ```
/// ```compile_fail
/// use ito_volume_sys::VolumeId;
/// fn inspect(volume: VolumeId) { let _ = volume.uuid(); }
/// let _ = VolumeId { uuid: [0; 16], subvolume: None };
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VolumeId {
    uuid: [u8; 16],
    subvolume: Option<NonZeroU64>,
}

impl VolumeId {
    fn new(uuid: [u8; 16], subvolume: Option<NonZeroU64>) -> io::Result<Self> {
        if uuid == [0; 16] {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok(Self { uuid, subvolume })
    }

    /// Unix filesystem UUID or Windows volume serial and filesystem tag.
    pub fn uuid(self) -> [u8; 16] {
        self.uuid
    }

    /// Btrfs subvolume whose inode numbers are local to this tree.
    pub fn subvolume(self) -> Option<NonZeroU64> {
        self.subvolume
    }
}

/// Query a borrowed directory synchronously. Reject registration if the
/// filesystem cannot report a persistent identity. Never substitute a
/// mount number or a device-derived statfs identifier. On macOS and iOS require
/// local APFS or journaled HFS+ with ownership enabled before sealing a root.
/// Android needs the same filesystem query as Linux even in app storage.
/// Windows requires NTFS with persistent ACLs and named streams. The caller
/// must separately verify the local drive root and its ancestors.
pub fn volume_id(file: &File) -> io::Result<VolumeId> {
    if !file.metadata()?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    return VolumeId::new(darwin::uuid(file)?, None);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    return linux::identify(file);
    #[cfg(windows)]
    windows::identify(file)
}
