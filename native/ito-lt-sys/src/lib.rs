//! The native feature owns isolated sessions and pulls copied alerts through a checked ABI.
//! Without it, this crate builds without CMake, external sources or a C++ runtime.

#![cfg(feature = "native")]

mod abi;
mod alert;
mod error;
mod ffi;
mod session;
mod torrent;

pub use abi::{VersionError, check_abi};
pub use alert::{AlertPage, NativeAlert};
pub use error::NativeError;
pub use session::NativeSession;
pub use torrent::{
    DiskRequest, Ingest, MAX_READ_BYTES, MAX_READ_REQUESTS, Priorities, SwarmStatus, TorrentFile,
    TorrentLayout, TorrentSession, TorrentSlot, Transport,
};
