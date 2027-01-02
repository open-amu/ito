//! The native feature owns isolated sessions and pulls copied alerts through a checked ABI.
//! Without it, this crate builds without CMake, external sources or a C++ runtime.

#![cfg(feature = "native")]

mod abi;
mod admission;
mod alert;
mod bencode;
mod discovery;
mod error;
mod ffi;
mod leaf;
#[cfg(any(target_os = "linux", target_os = "android"))]
mod multicast;
#[cfg(windows)]
mod multicast_windows;
mod session;
mod torrent;

pub use abi::{VersionError, check_abi};
pub use admission::{
    validate_metainfo, validate_private_metainfo, validate_topics, validate_tracker_metainfo,
};
pub use alert::{AlertPage, NativeAlert};
pub use bencode::{Bencode, BencodeError};
pub use discovery::{
    DiscoveryGrant, DiscoveryMode, DiscoveryReply, DiscoverySession, DiscoveryStatus,
    MAX_DHT_BOOTSTRAP, MAX_DHT_PEERS, MAX_DHT_TOPICS,
};
pub use error::NativeError;
pub use ffi::torrent::BlockProof;
#[cfg(any(target_os = "linux", target_os = "android"))]
pub use multicast::{restrict_multicast_v4, verify_multicast_v4};
#[cfg(windows)]
pub use multicast_windows::MulticastV4;
pub use session::NativeSession;
pub use torrent::{
    ConnectedPeer, DiskRequest, DiskStats, DiskWaiter, Ingest, ListenerPolicy, MAX_READ_BYTES,
    MAX_READ_REQUESTS, PeerAdmission, PeerOrigin, Priorities, SwarmStatus, TorrentFile,
    TorrentHashes, TorrentLayout, TorrentMetainfo, TorrentSession, TorrentSlot, TrackerIdentity,
    TrackerPolicy, TrackerRoute, TransferCounts, Transport, V2Piece, inspect_metainfo,
    tracker_peer_allowed, verify_piece,
};
