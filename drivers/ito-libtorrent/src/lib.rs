//! A supervised libtorrent session with an exclusive, pathless disk.

#[cfg(feature = "native")]
mod backend;
#[cfg(any(feature = "native", test))]
mod disk;

#[cfg(feature = "native")]
pub use backend::{DriverError, Libtorrent, LoopbackPeer, Observation, PieceState};
