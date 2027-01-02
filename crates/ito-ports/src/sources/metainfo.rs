//! A content identity is stable across envelopes. A digest of the whole
//! envelope can detect damage but cannot decide whether a retry is identical.

use super::{SourceError, TorrentNames};
use crate::{
    acceptance::Scope,
    checkpoint::Checkpoint,
    store::{History, StoreFailure},
};
use alloc::sync::Arc;
use ito_domain::{ByteRange, FileManifest, ManifestId, PieceMap, TaskId};

/// Upper bound for one complete, routing-free envelope, including piece layers.
pub const MAX_METAINFO_BYTES: usize = include!("../../../../limits/bt_metainfo_bytes.inc");

/// Full info-hashes of the original encoded info dictionary. A hybrid
/// must agree on both hashes. A truncated tracker topic is insufficient.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContentId {
    /// BitTorrent v1 only.
    V1([u8; 20]),
    /// BitTorrent v2 only.
    V2([u8; 32]),
    /// Both protocols refer to the same encoded dictionary.
    Hybrid {
        /// Complete v1 info-hash.
        v1: [u8; 20],
        /// Complete v2 info-hash.
        v2: [u8; 32],
    },
}

/// Bounded bytes shared through admission without copying the payload.
/// The trusted extractor supplies the identity. Never forward raw torrent
/// files or endpoint credentials to this constructor.
///
/// ```
/// use ito_ports::sources::MetainfoBytes;
/// fn size(value: &MetainfoBytes) -> usize { value.bytes().len() }
/// ```
/// ```compile_fail
/// use ito_ports::sources::MetainfoBytes;
/// fn replace(value: &mut MetainfoBytes) { value.bytes = Vec::new().into(); }
/// ```
#[derive(Clone, Eq, PartialEq)]
pub struct MetainfoBytes {
    bytes: Arc<[u8]>,
    content_id: ContentId,
    names: Option<Arc<TorrentNames>>,
}

impl MetainfoBytes {
    /// For a trusted parser or store only. Check the size before sharing.
    /// The producer must validate the layout and remove all outer routing fields.
    pub fn new(bytes: impl AsRef<[u8]>, content_id: ContentId) -> Result<Self, SourceError> {
        let bytes = bytes.as_ref();
        if bytes.is_empty() {
            return Err(SourceError::Invalid);
        }
        if bytes.len() > MAX_METAINFO_BYTES {
            return Err(SourceError::Limit);
        }
        Ok(Self {
            bytes: bytes.into(),
            content_id,
            names: None,
        })
    }

    /// Carry the trusted extractor's result through the original admission.
    /// The store loads display names separately from driver registration.
    pub fn with_names(mut self, names: Arc<TorrentNames>) -> Self {
        self.names = Some(names);
        self
    }

    /// Present only on an admission including display names.
    pub fn names(&self) -> Option<&TorrentNames> {
        self.names.as_deref()
    }

    /// Original bytes of the envelope, never re-encoded on replay.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Compare with the identity of the actual driver registration.
    pub fn content_id(&self) -> ContentId {
        self.content_id
    }
}

impl core::fmt::Debug for MetainfoBytes {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MetainfoBytes")
            .field("length", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// Only an original admission contributes to the receipt fingerprint.
/// A later supply must never turn a legacy retry into a different request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MetainfoStatus {
    /// Created without metainfo, for example from a magnet.
    Absent,
    /// Created before metainfo was recorded. Supply it before restart.
    Legacy,
    /// Metainfo committed with the original receipt.
    Admitted(ContentId),
    /// A later supply matches the layout but needs an independent recheck.
    Supplied(ContentId),
}

impl MetainfoStatus {
    /// Refuse a missing, different or unexpected registration before a
    /// grant. Legacy tasks keep their claims until supplied or removed.
    pub fn check_registration(self, registered: Option<ContentId>) -> Result<(), StoreFailure> {
        match self {
            Self::Admitted(expected) | Self::Supplied(expected) if registered == Some(expected) => {
                Ok(())
            }
            Self::Absent if registered.is_none() => Ok(()),
            _ => Err(StoreFailure::Unauthorized),
        }
    }

    /// A supplied layout alone cannot prove the user's old content.
    /// For a nonempty choice require at least one freshly verified selected
    /// piece, excluding pure padding and pieces outside the choice.
    pub fn check_recheck(self, snapshot: &Checkpoint) -> Result<(), StoreFailure> {
        match self {
            Self::Admitted(_) | Self::Absent => return Ok(()),
            Self::Legacy => return Err(StoreFailure::Unauthorized),
            Self::Supplied(_) => {}
        }
        let choice = snapshot.selection();
        let mut has_bytes = false;
        for &file_id in choice.files() {
            let file = choice
                .manifest()
                .file(file_id)
                .map_err(|_| StoreFailure::InvalidPlan)?;
            if file.length() == 0 {
                continue;
            }
            has_bytes = true;
            let full = ByteRange::new(0, file.length()).map_err(|_| StoreFailure::InvalidPlan)?;
            let pieces = PieceMap::new(file, full).map_err(|_| StoreFailure::InvalidPlan)?;
            // Checkpoint construction bounds the full bitmap and verifies its length.
            if pieces
                .piece_indices()
                .any(|index| snapshot.verified()[index as usize])
            {
                return Ok(());
            }
        }
        if has_bytes {
            return Err(StoreFailure::InvalidPlan);
        }
        Ok(())
    }
}

/// A trusted extractor supplies both values from the same parsed envelope.
/// Never accept an independent file list from the caller when attaching once.
pub trait MetainfoLayout {
    /// Apply the original manifest ID without opening a session or files.
    /// On invalid layout, discard the input and keep the task unchanged.
    fn for_manifest(
        &self,
        manifest: ManifestId,
    ) -> Result<(MetainfoBytes, FileManifest), SourceError>;
}

/// A write-once legacy attachment. It changes neither the original
/// request fingerprint nor the task snapshot.
pub type MetainfoPlan = crate::store::CommitPlan<MetainfoBytes, crate::store::MetainfoGuard>;

/// The writer uses a fixed-size identity. Only an authorized caller
/// retrieving the original input needs to materialize up to [MAX_METAINFO_BYTES].
pub trait MetainfoStore {
    /// Read the original names and effective selection at one revision.
    /// Missing or invisible IDs are indistinguishable.
    fn file_listing(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> Result<Option<super::FileListing>, StoreFailure>;

    /// Verify the envelope digest before returning bytes. No authority,
    /// no remaining payload or a deliberate omission never yields bytes.
    fn load_metainfo(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> Result<Option<MetainfoBytes>, StoreFailure>;

    /// Reload a host-owned registration after the client has disconnected.
    /// Require the exact live execution and claim. No discovery sources,
    /// user grant or file authority are returned.
    fn registration_metainfo(
        &self,
        history: History,
        owner: ito_domain::Execution,
    ) -> Result<Option<MetainfoBytes>, StoreFailure>;

    /// Read the identity for this history without copying the envelope.
    /// A grant must recheck the driver's identity in its transaction.
    fn metainfo_status(
        &self,
        history: History,
        task: TaskId,
    ) -> Result<MetainfoStatus, StoreFailure>;

    /// Attach once to a legacy task after rechecking its owner and confirmed
    /// layout. Resolve an unknown result with the same identity and layout.
    fn supply_metainfo(&self, plan: MetainfoPlan) -> Result<(), StoreFailure>;
}
