//! Managed files are reachable only through verified directory handles.
//! Writer and reader handles retain their locks until the last user closes.
//!
//! A driver can consume an authorized writer, but cannot construct or
//! reassemble one from unverified components.
//!
//! ```
//! use ito_fs::Writer;
//! fn accept(writer: Writer) {
//!     let _lease: Writer = writer;
//! }
//! ```
//! ```compile_fail
//! use ito_fs::Writer;
//! fn accept(writer: Writer) {
//!     let _lease: Writer = Writer { ..writer };
//! }
//! ```
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

mod container;
mod manifest;
mod object;
mod reader;
mod root;
mod stamp;
mod writer;

type Result<T> = std::result::Result<T, ito_ports::store::StoreFailure>;

pub use {container::Drain, reader::Reader, root::Root, writer::Writer};
