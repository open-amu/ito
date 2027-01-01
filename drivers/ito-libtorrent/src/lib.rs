//! A supervised libtorrent session with an exclusive, pathless disk.

#[cfg(feature = "native")]
mod backend;
#[cfg(any(feature = "native", test))]
mod disk;
#[cfg(feature = "native")]
pub mod sources;

#[cfg(feature = "native")]
pub use backend::mapping;
#[cfg(feature = "native")]
pub use backend::{
    DhtStatus, DiscoveryConfig, DriverError, Libtorrent, ListenerConfig, LoopbackPeer,
    LoopbackSwarm, Observation, OwnerTurns, PieceState, TransferSnapshot, TransferWaiter,
};
#[cfg(feature = "native")]
pub use ito_lt_sys::{ConnectedPeer, DiskStats, MAX_DHT_BOOTSTRAP, SwarmStatus};
