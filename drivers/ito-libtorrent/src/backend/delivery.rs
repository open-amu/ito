//! Authenticate the exact dispatch before adding a single torrent. Neither
//! file IDs nor binding IDs are derived from peer names or info hashes.

use super::{DriverError, Libtorrent, Result, attachment::Attachment};
use ito_domain::{
    CreateAttempt, CreateRejection, Download, FileId, FileManifest, LayoutEntry, ManifestId,
    RejectionCode,
};
use ito_lt_sys::{TorrentLayout, TorrentSlot};
use ito_ports::{
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    files::{FileKind, ManagedDriver, ManagedWrite, Manifest},
};

pub(super) fn layout(id: ManifestId, readback: TorrentLayout) -> Result<FileManifest> {
    let entries = readback
        .files
        .into_iter()
        .enumerate()
        .map(|(slot, file)| {
            let bytes = file.bytes;
            if file.padding {
                Ok(LayoutEntry::Padding { bytes })
            } else {
                let file_id = FileId::new(slot as u64 + 1).ok_or(DriverError::Invalid)?;
                Ok(LayoutEntry::Payload { file_id, bytes })
            }
        })
        .collect::<Result<Vec<_>>>()?;
    FileManifest::new(id, readback.piece_length.into(), &entries).map_err(|_| DriverError::Invalid)
}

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

    pub(super) fn mode(&self) -> Mode {
        match self.source {
            Source::ManagedMetainfo(_) => Mode::Metainfo,
            Source::TrackerMetainfo(_, privacy) => Mode::Trackers(privacy),
            Source::LoopbackMagnet(_) => Mode::Loopback,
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
