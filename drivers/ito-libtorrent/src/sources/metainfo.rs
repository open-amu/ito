//! Preserve the exact encoded info and piece layers. Never re-encode a
//! dictionary contributing to torrent identity or forward unknown outer keys.

mod paths;

use ito_domain::{FileManifest, ManifestId};
use ito_lt_sys::{Bencode, BencodeError, TorrentFile, inspect_metainfo};
use ito_ports::sources::{MetainfoBytes, SourceError, SourceKind, SourceList, TorrentNames};

/// Routing-free input with a verified native layout. No file ownership,
/// transfer permission or proof of local possession follows from extraction.
///
/// ```
/// use ito_libtorrent::sources::Metainfo;
/// assert!(Metainfo::extract(b"de").is_err());
/// ```
/// ```compile_fail
/// use ito_libtorrent::sources::Metainfo;
/// assert!(Metainfo::extract(b"de").is_err());
/// fn forge(info: &mut Metainfo) { info.private = false; }
/// ```
pub struct Metainfo {
    bytes: MetainfoBytes,
    piece_length: u32,
    files: Vec<TorrentFile>,
    v2_roots: Vec<[u8; 32]>,
    has_required_piece_layers: bool,
    private: bool,
}

impl Metainfo {
    /// Accept one unambiguous bencoded root up to [ito_ports::sources::MAX_METAINFO_BYTES]. A usable
    /// announce list supersedes the fallback tracker. Preserve tier order.
    /// Reject invalid layouts before admission, without reserving a session.
    /// Missing v2 piece layers leave the identity intact. Loading a file
    /// spanning several pieces offline still requires its piece layer.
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
        let mut encoding = None;
        for (field, value) in root.dictionary().ok_or(SourceError::Invalid)? {
            match field {
                b"announce" => fallback = Some(value),
                b"announce-list" => tiers = Some(value),
                b"encoding" => encoding = value.bytes().and_then(super::names::canonical_encoding),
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
            .any(|(k, v)| k == b"private" && v.encoded() != b"i0e");
        let mut bytes = b"d4:info".to_vec();
        bytes.extend_from_slice(info.encoded());
        if let Some(layers) = layers {
            bytes.extend_from_slice(b"12:piece layers");
            bytes.extend_from_slice(layers.encoded());
        }
        bytes.push(b'e');
        let parsed = inspect_metainfo(&bytes).map_err(|_| SourceError::Invalid)?;
        if let Some(label) = encoding {
            // Expanding a short alias at the byte ceiling must not evict
            // identity bytes. Only canonical hints can participate in replay.
            let hint = format!("8:encoding{}:{label}", label.len());
            if bytes.len() <= ito_ports::sources::MAX_METAINFO_BYTES.saturating_sub(hint.len()) {
                bytes.splice(1..1, hint.bytes());
            }
        }
        let bytes = MetainfoBytes::new(bytes, super::content_id(parsed.hashes))?;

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
        Ok((
            Self {
                bytes,
                private,
                piece_length: parsed.piece_length,
                files: parsed.files,
                v2_roots: parsed.v2_roots,
                has_required_piece_layers: parsed.has_required_piece_layers,
            },
            sources,
        ))
    }

    /// The private bit from precisely the dictionary supplied to the driver.
    pub fn is_private(&self) -> bool {
        self.private
    }

    /// Check before registration or one-time supply. Missing or invalid
    /// v2 layers prevent offline use without changing the content identity.
    pub fn has_required_piece_layers(&self) -> bool {
        self.has_required_piece_layers
    }

    /// Decode portable names only on demand. Each payload, including empty
    /// files, gets the same ID as in the native layout. Padding has no name.
    pub fn names(&self) -> Result<TorrentNames, SourceError> {
        paths::names(self)
    }

    /// Share the original info, optional piece layers and known encoding label.
    pub fn metainfo_bytes(&self) -> &MetainfoBytes {
        &self.bytes
    }

    /// Apply the host's immutable mapping ID to the native slot order.
    /// Registration and later readback use the same file IDs for this layout.
    pub fn layout(&self, manifest: ManifestId) -> Result<FileManifest, SourceError> {
        super::layout(manifest, self.piece_length, &self.files)
    }

    /// Consume the envelope for driver registration.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes.bytes().to_vec()
    }
}

impl ito_ports::sources::MetainfoLayout for Metainfo {
    fn for_manifest(
        &self,
        manifest: ManifestId,
    ) -> Result<(MetainfoBytes, FileManifest), SourceError> {
        if !self.has_required_piece_layers() {
            return Err(SourceError::Invalid);
        }
        Ok((self.bytes.clone(), self.layout(manifest)?))
    }
}

fn trackers(list: &mut SourceList, tiers: Bencode<'_>) -> Result<(), SourceError> {
    let Some(groups) = tiers.list() else {
        return Ok(());
    };
    let mut tier = 0u16;
    for group in groups {
        let Some(entries) = group.list() else {
            continue;
        };
        let before = list.entries().len();
        for entry in entries {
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
    list.consider(kind, tier, value.bytes())?;
    Ok(())
}
