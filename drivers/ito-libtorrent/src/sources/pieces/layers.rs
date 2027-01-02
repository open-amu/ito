//! A layer can cover several identical files. Keep one checked copy of
//! its root list and map each file using its own absolute offset.

use super::{Bencode, Corrupt, StoreFailure, field};
use ito_lt_sys::TorrentFile;
use std::{collections::BTreeMap, sync::Arc};

type Layer = Arc<[[u8; 32]]>;

pub(super) struct FileLayer {
    pub(super) offset: u64,
    pub(super) bytes: u64,
    pub(super) hashes: Layer,
}

pub(super) fn layers(
    root: Bencode<'_>,
    width: u64,
    files: &[TorrentFile],
    roots: &[[u8; 32]],
) -> Result<Box<[FileLayer]>, StoreFailure> {
    if files.len() != roots.len() {
        return Err(Corrupt);
    }
    let mut layers = BTreeMap::<[u8; 32], Layer>::new();
    if let Some(table) = field(root, b"piece layers") {
        for (key, data) in table.dictionary().ok_or(Corrupt)? {
            let (hashes, rest) = data.bytes().ok_or(Corrupt)?.as_chunks::<32>();
            if !rest.is_empty() || layers.len() == files.len() {
                return Err(Corrupt);
            }
            layers.insert(key.try_into().map_err(|_| Corrupt)?, hashes.into());
        }
    }
    let mut result = Vec::with_capacity(files.len());
    let mut offset = 0_u64;
    for (file, root) in files.iter().zip(roots) {
        let bytes = file.bytes;
        if !file.padding && bytes != 0 {
            // A single piece may have no dictionary entry at all.
            let hashes: Layer = if bytes <= width {
                Arc::from([*root])
            } else {
                layers.get(root).ok_or(Corrupt)?.clone()
            };
            if !offset.is_multiple_of(width) || hashes.len() as u64 != bytes.div_ceil(width) {
                return Err(Corrupt);
            }
            result.push(FileLayer {
                offset,
                bytes,
                hashes,
            });
        }
        offset = offset.checked_add(bytes).ok_or(Corrupt)?;
    }
    if result.is_empty() {
        return Err(Corrupt);
    }
    Ok(result.into_boxed_slice())
}
