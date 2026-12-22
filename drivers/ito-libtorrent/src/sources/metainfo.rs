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
    /// Accept a single canonical bencoded root up to 4 MiB. An announce
    /// list supersedes the fallback tracker. Never shuffle tiers on intake.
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
        } else if let Some(value) = fallback {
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
    let mut groups = tiers.list().ok_or(SourceError::Invalid)?.peekable();
    if groups.peek().is_none() {
        return Err(SourceError::Invalid);
    }
    for (index, group) in groups.enumerate() {
        if index >= MAX_SOURCES {
            return Err(SourceError::Limit);
        }
        let tier = u16::try_from(index).map_err(|_| SourceError::Limit)?;
        let mut entries = group.list().ok_or(SourceError::Invalid)?.peekable();
        if entries.peek().is_none() {
            return Err(SourceError::Invalid);
        }
        for entry in entries {
            add(list, SourceKind::Tracker, tier, entry)?;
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
    let url = core::str::from_utf8(bytes).map_err(|_| SourceError::Invalid)?;
    list.push(kind, tier, url)
}
