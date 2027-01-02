//! Extract host-owned discovery inputs before registering a native session.
//! The host must authenticate the source version and protect the nonempty
//! list during file admission. Neither extraction nor admission grants access.

mod layout;
mod magnet;
mod metainfo;
mod names;
mod pieces;

pub(crate) use layout::{content_id, layout};
pub use magnet::{MAX_MAGNET_BYTES, MAX_MAGNET_FIELDS, Magnet};
pub use metainfo::Metainfo;
pub use pieces::PieceHashes;

use ito_lt_sys::Bencode;
use std::borrow::Cow;

fn field<'a>(value: Bencode<'a>, key: &[u8]) -> Option<Bencode<'a>> {
    value
        .dictionary()?
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value)
}

// Only the extractor's canonical display label may precede info. Keep
// both native gates strict, including for hosts supplying their own bytes.
pub(crate) fn native_metadata(mut bytes: Cow<'_, [u8]>) -> Option<Cow<'_, [u8]>> {
    const PREFIX: &[u8] = b"d8:encoding";
    if bytes.starts_with(PREFIX) {
        let root = Bencode::parse(&bytes).ok()?;
        let encoding = field(root, b"encoding")?;
        let label = encoding.bytes()?;
        if names::canonical_encoding(label)?.as_bytes() != label {
            return None;
        }
        let end = PREFIX.len().checked_add(encoding.encoded().len())?;
        bytes.to_mut().drain(1..end);
    }
    Some(bytes)
}
