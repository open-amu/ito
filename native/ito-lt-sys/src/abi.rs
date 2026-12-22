//! Verify the bridge before calling even the upstream version query.

use core::fmt;

use super::ffi;

const ABI_VERSION: u32 = 15;
const LIBRARY_VERSION: u32 = 20_016;

/// The native dependency cannot be registered. Replace the incompatible build
/// before retrying. No runtime state has been created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionError {
    /// The bridge does not implement this Rust binding's calling convention.
    Bridge,
    /// The linked libtorrent, its headers or its release pin disagree.
    Library,
}

impl fmt::Display for VersionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Bridge => "incompatible native bridge",
            Self::Library => "incompatible libtorrent release",
        })
    }
}

impl core::error::Error for VersionError {}

/// Check the linked library without creating a session or starting threads.
/// Repeated calls are independent and leave no resources to release.
pub fn check_abi() -> Result<(), VersionError> {
    verify(ffi::abi_version(), ffi::library_version)
}

fn verify(abi_version: u32, library_version: impl FnOnce() -> u32) -> Result<(), VersionError> {
    if abi_version != ABI_VERSION {
        return Err(VersionError::Bridge);
    }
    if library_version() != LIBRARY_VERSION {
        return Err(VersionError::Library);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
