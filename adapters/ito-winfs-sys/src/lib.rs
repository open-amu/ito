//! Windows storage calls borrow pinned handles, keeping ownership with the adapter.
#![cfg(windows)]

mod directory;

pub use directory::flush_directory;
