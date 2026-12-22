//! Extract host-owned discovery inputs before registering a native session.
//! The host must authenticate the source version and protect the nonempty
//! list during file admission. Neither extraction nor admission grants access.

mod magnet;
mod metainfo;

pub use magnet::{MAX_MAGNET_BYTES, MAX_MAGNET_FIELDS, Magnet};
pub use metainfo::Metainfo;
