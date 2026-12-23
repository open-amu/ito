//! Preserve the exact encoded info and piece layers. Never re-encode a
//! dictionary contributing to torrent identity or forward unknown outer keys.

use ito_lt_sys::{Bencode, BencodeError, validate_metainfo};
use ito_ports::sources::{MAX_SOURCES, SourceError, SourceKind, SourceList};

/// Routing-free input to the managed driver. The private flag is only an
/// assertion until the host verifies the content identity and native layout.
///
/// ```
/// use ito_libtorrent::sources::Metainfo;
/// assert!(Metainfo::extract(b"de").is_err());
/// ```
/// ```compile_fail
/// use ito_libtorrent::sources::Metainfo;
/// assert!(Metainfo::extract(b"de").is_err());
/// let _ = Metainfo { bytes: vec![], private: false };
/// ```
pub struct Metainfo {
    bytes: Vec<u8>,
    private: bool,
}

impl Metainfo {
    /// Accept a single canonical bencoded root up to 4 MiB. A usable
    /// announce list supersedes the fallback tracker. Preserve tier order.
    pub fn extract(input: &[u8]) -> Result<(Self, SourceList), SourceError> {
        let root = Bencode::parse(input).map_err(|e| match e {
            BencodeError::Invalid => SourceError::Invalid,
            BencodeError::Limit => SourceError::Limit,
        })?;
        let mut fallback = None;
        let mut tiers = None;
        let mut seeds = None;
        let mut urls = None;
        let mut info = None;
        let mut layers = None;
        for (field, value) in root.dictionary().ok_or(SourceError::Invalid)? {
            match field {
                b"announce" => fallback = Some(value),
                b"announce-list" => tiers = Some(value),
                b"httpseeds" => seeds = Some(value),
                b"url-list" => urls = Some(value),
                b"info" => info = Some(value),
                b"piece layers" => layers = Some(value),
                // Nodes and arbitrary extensions have no routing authority.
                _ => {}
            }
        }
        let info = info.ok_or(SourceError::Invalid)?;
        let private = info
            .dictionary()
            .ok_or(SourceError::Invalid)?
            .any(|(k, v)| k == b"private" && v.integer() == Some(1));
        let mut bytes = b"d4:info".to_vec();
        bytes.extend_from_slice(info.encoded());
        if let Some(layers) = layers {
            bytes.extend_from_slice(b"12:piece layers");
            bytes.extend_from_slice(layers.encoded());
        }
        bytes.push(b'e');
        if !validate_metainfo(&bytes) {
            return Err(SourceError::Invalid);
        }

        let mut sources = SourceList::new();
        if let Some(tiers) = tiers {
            trackers(&mut sources, tiers)?;
        }
        if sources.entries().is_empty()
            && let Some(value) = fallback
        {
            add(&mut sources, SourceKind::Tracker, 0, value)?;
        }
        for (group, kind) in [(seeds, SourceKind::HttpSeed), (urls, SourceKind::WebSeed)] {
            if let Some(value) = group {
                if let Some(entries) = value.list() {
                    for entry in entries {
                        add(&mut sources, kind, 0, entry)?;
                    }
                } else {
                    add(&mut sources, kind, 0, value)?;
                }
            }
        }
        Ok((Self { bytes, private }, sources))
    }

    /// The private bit from precisely the dictionary supplied to the driver.
    pub fn is_private(&self) -> bool {
        self.private
    }

    /// Consume the envelope for driver registration.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

fn trackers(list: &mut SourceList, tiers: Bencode<'_>) -> Result<(), SourceError> {
    let groups = tiers.list().ok_or(SourceError::Invalid)?;
    let mut tier = 0u16;
    for (index, group) in groups.enumerate() {
        if index >= MAX_SOURCES {
            return Err(SourceError::Limit);
        }
        let before = list.entries().len();
        for entry in group.list().ok_or(SourceError::Invalid)? {
            add(list, SourceKind::Tracker, tier, entry)?;
        }
        // Dropped and duplicate-only tiers cannot change the replay tag.
        if list.entries().len() != before {
            tier = tier.checked_add(1).ok_or(SourceError::Limit)?;
        }
    }
    Ok(())
}

fn add(
    list: &mut SourceList,
    kind: SourceKind,
    tier: u16,
    value: Bencode<'_>,
) -> Result<(), SourceError> {
    let bytes = value.bytes().ok_or(SourceError::Invalid)?;
    list.consider(kind, tier, Some(bytes))?;
    Ok(())
}
