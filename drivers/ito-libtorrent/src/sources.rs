//! Extract host-owned discovery inputs before registering a native session.
//! The host must authenticate the source version and protect the nonempty
//! list during file admission. Neither extraction nor admission grants access.

mod layout;
mod magnet;
mod metainfo;
mod pieces;

pub(crate) use layout::{content_id, layout};
pub use magnet::{MAX_MAGNET_BYTES, MAX_MAGNET_FIELDS, Magnet};
pub use metainfo::Metainfo;
pub use pieces::PieceHashes;
