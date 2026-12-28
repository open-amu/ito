//! Authenticate the exact dispatch before adding a single torrent. Neither
//! file IDs nor binding IDs are derived from peer names or info hashes.

use super::{DriverError, Libtorrent, Result, attachment::Attachment};
use ito_domain::{CreateAttempt, CreateRejection, Download, ManifestId, RejectionCode};
use ito_lt_sys::{NativeError, TorrentSlot, inspect_metainfo};
use ito_ports::{
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    files::{FileKind, ManagedDriver, ManagedWrite, Manifest},
    sources::ContentId,
};

pub(super) fn reject(attempt: CreateAttempt) -> CreateEvidence {
    match RejectionCode::new(1) {
        Some(reason) => CreateEvidence::Rejected(CreateRejection { attempt, reason }),
        None => CreateEvidence::OutcomeUnknown(attempt),
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Mode {
    Metainfo,
    Trackers(ito_domain::SourcePrivacy),
    Loopback,
}

pub(super) enum Source {
    TrackerMetainfo(Vec<u8>, ito_domain::SourcePrivacy),
    ManagedMetainfo(Vec<u8>),
    LoopbackMagnet(String),
    Rejected,
}

pub(super) struct Registration {
    download: Download,
    manifest: ManifestId,
    source: Source,
    slot: TorrentSlot,
}

impl Registration {
    pub(super) fn matches(&self, download: Download, manifest: Option<ManifestId>) -> bool {
        self.download == download && manifest.is_none_or(|key| key == self.manifest)
    }

    pub(super) fn new(
        download: Download,
        manifest: ManifestId,
        source: Source,
        slot: TorrentSlot,
    ) -> Self {
        Self {
            download,
            manifest,
            source,
            slot,
        }
    }

    // A malformed layout used to yield an inspectable rejection at dispatch.
    // Keep that outcome for a task without metainfo, but discard the input now:
    // a registration without a content ID must never load a torrent file.
    pub(super) fn prepare(&mut self) -> Result<(Mode, Option<ContentId>)> {
        let (mode, bytes) = match &self.source {
            Source::ManagedMetainfo(bytes) => (Mode::Metainfo, bytes),
            Source::TrackerMetainfo(bytes, privacy) => (Mode::Trackers(*privacy), bytes),
            Source::LoopbackMagnet(_) => return Ok((Mode::Loopback, None)),
            Source::Rejected => return Err(DriverError::Invalid),
        };
        match inspect_metainfo(bytes) {
            // The host can retry with the same identity and complete layers.
            // Refuse now so the writer grant is still available for that retry.
            Ok(parsed) if !parsed.has_required_piece_layers => Err(DriverError::Invalid),
            Ok(parsed) => Ok((mode, Some(crate::sources::content_id(parsed.hashes)))),
            Err(NativeError::Invalid) => {
                self.source = Source::Rejected;
                Ok((mode, None))
            }
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn close(self) -> Result<()> {
        Ok(self.slot.close()?)
    }

    pub(super) fn attach<W: ManagedWrite>(
        self,
        download: Download,
        boundary: Option<usize>,
        writer: W,
    ) -> Result<Attachment<W>> {
        let Some(boundary) = boundary.filter(|_| self.download == download) else {
            let closed = writer.close().map_err(DriverError::Storage);
            self.close()?;
            closed?;
            return Err(DriverError::Unauthorized);
        };
        let loaded = match self.source {
            Source::ManagedMetainfo(bytes) | Source::TrackerMetainfo(bytes, _) => {
                self.slot.load(&bytes)
            }
            Source::LoopbackMagnet(uri) => self.slot.load_magnet(&uri),
            Source::Rejected => self.slot.close().and(Err(NativeError::Invalid)),
        };
        let native = match loaded {
            Ok(native) => native,
            Err(error) => {
                writer.close().map_err(DriverError::Storage)?;
                return Err(error.into());
            }
        };
        Attachment::attach(native, self.manifest, writer, boundary)
    }
}

impl<W: ManagedWrite> CreateDriver for Libtorrent<W> {
    fn create(&self, attempt: CreateAttempt, _: Download) -> CreateEvidence {
        self.call(move |owner| owner.lifetime.unmanaged(attempt))
            .unwrap_or(CreateEvidence::OutcomeUnknown(attempt))
    }

    fn inventory(
        &self,
        attempt: CreateAttempt,
    ) -> std::result::Result<CreateEvidence, InventoryRetry> {
        self.call(move |owner| owner.lifetime.inventory(attempt))
            .map_err(|_| InventoryRetry::Unavailable)
    }
}

impl<W: ManagedWrite> ManagedDriver<W> for Libtorrent<W> {
    fn content_id(&self) -> Option<ContentId> {
        self.content_id
    }

    fn create_files(
        &self,
        attempt: CreateAttempt,
        download: Download,
        manifest: &Manifest,
        writer: W,
    ) -> CreateEvidence {
        let mut edges = manifest
            .artifacts
            .iter()
            .enumerate()
            .filter(|(_, item)| item.target.kind == FileKind::Boundary);
        let index = edges.next().map(|(index, _)| index);
        if attempt.execution.session != self.session {
            let _ = writer.close();
            return reject(attempt);
        }
        let index = index.filter(|_| {
            manifest.check().is_ok()
                && manifest.artifacts.len() == writer.base_count()
                && edges.next().is_none()
        });
        self.call(move |owner| {
            let evidence = owner.lifetime.bind(attempt, download, index, writer);
            if let CreateEvidence::Bound(binding) = evidence {
                owner.shutdown.bind(binding);
            }
            evidence
        })
        .unwrap_or(CreateEvidence::OutcomeUnknown(attempt))
    }
}
