//! Discovery already owns the base group. Stopping it never waits for
//! metainfo, and no payload route exists before a complete layout is known.

use super::{
    DriverError, Result,
    transfer::{Live, Retirement},
};
use crate::disk::ManagedDisk;
use ito_domain::ManifestId;
use ito_lt_sys::TorrentSession;
use ito_ports::files::ManagedWrite;

pub(super) enum Attachment<W: ManagedWrite> {
    Discovery {
        native: TorrentSession,
        manifest: ManifestId,
        writer: W,
        boundary: usize,
    },
    Ready(Box<Live<W>>),
    Failed(DriverError),
}

impl<W: ManagedWrite> Attachment<W> {
    pub(super) fn attach(
        native: TorrentSession,
        manifest: ManifestId,
        writer: W,
        boundary: usize,
    ) -> Result<Self> {
        let mut group = Self::Discovery {
            native,
            manifest,
            writer,
            boundary,
        };
        match group.ready() {
            Ok(_) | Err(DriverError::Pending) => Ok(group),
            Err(error) => {
                group.retire().finish()?;
                Err(error)
            }
        }
    }

    pub(super) fn ready(&mut self) -> Result<&mut Live<W>> {
        if let Self::Discovery {
            native, manifest, ..
        } = self
        {
            let current = native.inspect()?;
            let layout = crate::sources::layout(*manifest, current.piece_length, &current.files)
                .map_err(|_| DriverError::Invalid)?;
            let failed = Self::Failed(DriverError::Native);
            let Self::Discovery {
                native,
                writer,
                boundary,
                ..
            } = std::mem::replace(self, failed)
            else {
                return Err(DriverError::Native);
            };
            *self = match ManagedDisk::new(writer, &layout, boundary) {
                Ok(disk) => Self::Ready(Box::new(Live::new(native, disk, layout))),
                Err(error) => Self::Failed(DriverError::Storage(error)),
            };
        }
        match self {
            Self::Ready(live) => Ok(live),
            Self::Failed(error) => Err(*error),
            Self::Discovery { .. } => Err(DriverError::Pending),
        }
    }

    pub(super) fn motion(&mut self, paused: bool) -> Result<()> {
        match self.ready() {
            Ok(live) => live.pause(paused),
            Err(DriverError::Pending) => {
                let Self::Discovery { native, .. } = self else {
                    return Err(DriverError::Pending);
                };
                Ok(native.pause(paused)?)
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn observed_pause(&mut self) -> Result<bool> {
        match self.ready() {
            Ok(live) => live.observed_pause(),
            Err(DriverError::Pending) => {
                let Self::Discovery { native, .. } = self else {
                    return Err(DriverError::Pending);
                };
                native.paused().map_err(DriverError::from)
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn selected(&self) -> bool {
        matches!(self, Self::Ready(live) if live.has_selection())
    }

    pub(super) fn retire(self) -> Retirement<W> {
        match self {
            Self::Discovery {
                mut native, writer, ..
            } => {
                let count = writer.base_count();
                let joined = native.close().map_err(DriverError::from);
                let closed = writer
                    .try_close_for_retirement()
                    .map_err(DriverError::Storage);
                Retirement::complete(joined.and(closed).map(|group| (count, group)))
            }
            Self::Ready(live) => live.retire(),
            Self::Failed(error) => Retirement::complete(Err(error)),
        }
    }
}
