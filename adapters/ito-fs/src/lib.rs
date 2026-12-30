//! Managed files are reachable only through verified directory handles.
//! Write and read handles retain their locks until the last user closes.
//!
//! A driver can consume an authorized write handle, but cannot construct or
//! reassemble one from unverified components.
//!
//! ```
//! use ito_fs::WriteHandle;
//! fn accept(handle: WriteHandle) {
//!     let _lease: WriteHandle = handle;
//! }
//! ```
//! ```compile_fail
//! use ito_fs::WriteHandle;
//! fn accept(handle: WriteHandle) {
//!     let _lease: WriteHandle = WriteHandle { ..handle };
//! }
//! ```
#![forbid(unsafe_code)]
#![cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_arch = "x86_64", target_env = "msvc")
))]

mod container;
mod guard;
mod manifest;
mod object;
mod os;
mod pin;
mod read_group;
mod reader;
mod root;
mod stamp;
mod write_handle;

type Result<T> = std::result::Result<T, ito_ports::store::StoreFailure>;

pub use {
    guard::{Drain, PayloadGuard},
    read_group::ReadGroup,
    reader::Reader,
    root::{Root, create_private_directory},
    write_handle::{PayloadHandle, WriteHandle},
};
