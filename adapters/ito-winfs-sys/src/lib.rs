//! Windows storage calls borrow pinned handles, keeping ownership with the adapter.
#![cfg(windows)]

mod directory;
mod error;
pub mod handles;
pub mod open;
mod privacy;
mod publish;

pub use directory::{check_ntfs, flush_directory};
use error::nt_error;
pub use error::{Failure, classify};
pub use privacy::{check_private, check_private_parent, check_protected};
pub use publish::{check_path, move_write_through};
