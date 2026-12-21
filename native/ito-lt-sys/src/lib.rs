//! The native feature exposes a checked version handshake, with no session or driver.
//! Without it, this crate builds without CMake, external sources or a C++ runtime.

#[cfg(feature = "native")]
mod abi;
#[cfg(feature = "native")]
mod ffi;

#[cfg(feature = "native")]
pub use abi::{VersionError, check_abi};
