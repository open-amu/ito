//! One worker owns one writer and its volatile block coverage. Only a
//! confirmed selection permits transfers, and file bytes alone prove nothing.

mod coverage;
mod reselection;
mod routing;

use ito_domain::{FileManifest, Selection};
use ito_ports::{
    files::{MAX_SLOTS, MAX_TARGETS, ManagedPayload, ManagedWrite},
    store::StoreFailure,
};

use coverage::Coverage;
use reselection::Mapping;
use routing::{Destination, Routes};

type Result<T> = std::result::Result<T, StoreFailure>;
const BLOCK: u64 = 16 * 1024;
const MAX_PIECE_LENGTH: u64 = 4 * 1024 * 1024;
const MAX_PIECES: u64 = 1_048_576;

/// The owner serializes all transfers and stops submitting before close.
/// Covers at most 4 TiB with one bit per touched 16 KiB block. Drop cancels
/// without a final audit. A new owner always starts without coverage.
#[must_use]
pub(crate) struct ManagedDisk<W: ManagedWrite> {
    writer: W,
    manifest: FileManifest,
    boundary_index: usize,
    mapping: Mapping,
    coverage: Coverage,
}

impl<W: ManagedWrite> ManagedDisk<W> {
    pub(crate) fn new(writer: W, manifest: &FileManifest, boundary_index: usize) -> Result<Self> {
        let length = manifest.piece_length();
        if !length.is_multiple_of(BLOCK)
            || !(BLOCK..=MAX_PIECE_LENGTH).contains(&length)
            || manifest.slot_count() > MAX_SLOTS
            || manifest.piece_count() > MAX_PIECES
            || writer.base_count() > MAX_TARGETS
        {
            writer.close()?;
            return Err(StoreFailure::OutOfRange);
        }
        if writer.has_payloads()
            || boundary_index >= writer.base_count()
            || !writer.has_boundary(boundary_index)
        {
            writer.close()?;
            return Err(StoreFailure::Unauthorized);
        }
        Ok(Self {
            writer,
            manifest: manifest.clone(),
            boundary_index,
            mapping: Mapping::Detached,
            coverage: Coverage::default(),
        })
    }

    pub(crate) fn base_count(&self) -> usize {
        self.writer.base_count()
    }

    pub(crate) fn has_payloads(&self) -> bool {
        self.writer.has_payloads()
    }

    /// Only a piece intersecting an installed payload can be requested.
    /// The length includes any unselected neighbors and synthetic padding.
    pub(crate) fn selected_piece_length(&self, index: u32) -> Result<usize> {
        let Mapping::Installed(routes) = &self.mapping else {
            return Err(StoreFailure::Unauthorized);
        };
        Ok(routes.piece(index)?.len())
    }

    /// Even a failed write may have changed physical bytes. After the first
    /// attempt a priority change requires a fresh native verification pass.
    pub(crate) fn has_data(&self) -> bool {
        self.coverage.has_data()
    }

    /// Reject malformed transfers before retiring the current selection.
    /// Once installation starts an error leaves neither selection usable.
    pub(crate) fn install(&mut self, selection: &Selection, payloads: W::Payload) -> Result<()> {
        if selection.files().len() > MAX_TARGETS {
            payloads.close()?;
            return Err(StoreFailure::OutOfRange);
        }
        if self.has_data() || !self.mapping.replaceable() || !payloads.matches(selection.files()) {
            payloads.close()?;
            return Err(StoreFailure::Unauthorized);
        }
        let routes = match Routes::new(&self.manifest, selection) {
            Ok(routes) => routes,
            Err(error) => {
                payloads.close()?;
                return Err(error);
            }
        };
        self.mapping = Mapping::Detached;
        self.writer.install_payloads(payloads)?;
        self.mapping = Mapping::Installed(routes);
        Ok(())
    }

    pub(crate) fn detach(&mut self) -> Result<()> {
        self.mapping = Mapping::Detached;
        self.writer.detach_payloads()
    }

    pub(crate) fn write(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        let routes = self
            .mapping
            .writable(offset / self.manifest.piece_length())?;
        let transfer = routes.block(offset, bytes)?;
        let pending = self.coverage.begin(offset);
        for slice in transfer.slices() {
            match slice.destination {
                Destination::Padding => {}
                Destination::Payload(file_id) => {
                    self.writer
                        .write_payload_at(file_id, slice.offset, &bytes[slice.buffer])?;
                }
                Destination::Boundary => {
                    self.writer.write_boundary_at(
                        self.boundary_index,
                        slice.offset,
                        &bytes[slice.buffer],
                    )?;
                }
            }
        }
        pending.complete();
        Ok(())
    }

    /// Hash and peer requests may read a subrange of a block. A later error
    /// must not expose bytes already read from another member of the piece.
    pub(crate) fn read(&mut self, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.read_exact(offset, bytes)
            .inspect_err(|_| bytes.fill(0))
    }

    fn read_exact(&mut self, offset: u64, bytes: &mut [u8]) -> Result<()> {
        let routes = self.mapping.active()?;
        let transfer = routes.request(offset, bytes.len())?;
        for slice in transfer.slices() {
            if slice.destination != Destination::Padding && !self.coverage.includes(slice.absolute)
            {
                return Err(StoreFailure::Unavailable);
            }
        }
        for slice in transfer.slices() {
            let target = &mut bytes[slice.buffer];
            match slice.destination {
                Destination::Padding => target.fill(0),
                Destination::Payload(file_id) => {
                    self.writer.read_payload_at(file_id, slice.offset, target)?
                }
                Destination::Boundary => {
                    self.writer
                        .read_boundary_at(self.boundary_index, slice.offset, target)?
                }
            }
        }
        Ok(())
    }

    /// The serialized worker reaches this barrier after all earlier I/O.
    /// libtorrent may request only failed v2 blocks again. A hash failure
    /// revokes trust in the piece, not physical coverage for the next hash.
    pub(crate) fn clear(&mut self, piece: u64) -> Result<()> {
        if piece >= self.manifest.piece_count() {
            return Err(StoreFailure::OutOfRange);
        }
        Ok(())
    }

    pub(crate) fn flush(&mut self) -> Result<()> {
        self.writer.flush()
    }

    pub(crate) fn close(mut self) -> Result<()> {
        let payloads = if self.has_payloads() {
            self.detach()
        } else {
            Ok(())
        };
        payloads.and(self.writer.close())
    }
}

#[cfg(test)]
mod tests;
