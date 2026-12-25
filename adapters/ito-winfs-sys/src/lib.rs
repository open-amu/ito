//! Windows storage calls borrow pinned handles, keeping ownership with the adapter.
#![cfg(windows)]

mod directory;
mod error;
pub mod handles;
pub mod open;
mod privacy;

pub use directory::flush_directory;
use error::nt_error;
pub use error::{Failure, classify};
pub use privacy::check_private;
