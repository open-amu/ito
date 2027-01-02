//! Managed files are reachable only through verified directory handles.
//! Write and read handles retain their locks until the last user closes.
//!
//! A driver can consume an authorized write handle, but cannot construct or
//! reassemble one from unverified components.
//!
//! On Android and iOS the application must choose a dedicated private
//! parent outside every managed tree for each root or new directory.
//! The OS sandbox and caller must protect the path above that parent.
//! Shared storage and App Groups are unsupported. The adapter pins the
//! parent, requires the effective user to own it without group or other
//! write access and checks it again with each root audit.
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
    target_os = "android",
    target_os = "macos",
    target_os = "ios",
    all(windows, target_arch = "x86_64", target_env = "msvc")
))]

mod container;
mod export;
mod guard;
mod manifest;
mod object;
mod open_files;
mod os;
mod pin;
mod read_group;
mod reader;
mod root;
mod stamp;
mod write_handle;

type Result<T> = std::result::Result<T, ito_ports::store::StoreFailure>;

pub use {
    export::{ExportStage, ExportTarget},
    guard::{Drain, PayloadGuard},
    open_files::OpenFiles,
    read_group::ReadGroup,
    reader::Reader,
    root::{Root, create_private_directory},
    write_handle::{PayloadHandle, WriteHandle},
};
