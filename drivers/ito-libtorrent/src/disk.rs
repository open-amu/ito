//! One worker owns one writer and its volatile block coverage. Only a
//! confirmed selection permits transfers, and file bytes alone prove nothing.

mod coverage;
mod read;
mod reselection;
mod routing;

use ito_domain::{FileManifest, Selection};
use ito_ports::{
    files::{MAX_SLOTS, MAX_TARGETS, ManagedPayload, ManagedWrite, PayloadInstallation},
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

    #[cfg(feature = "native")]
    pub(crate) fn check_pins(&self) -> Result<()> {
        self.writer.check_pins()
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
    pub(crate) fn try_install(
        &mut self,
        selection: &Selection,
        payloads: W::Payload,
    ) -> Result<PayloadInstallation<W::Payload>> {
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
        let result = self.writer.try_install_payloads(payloads)?;
        if matches!(result, PayloadInstallation::Installed) {
            self.mapping = Mapping::Installed(routes);
        }
        Ok(result)
    }

    #[cfg(test)]
    fn detach(&mut self) -> Result<()> {
        self.mapping = Mapping::Detached;
        self.writer.detach_payloads()
    }

    /// Write whole blocks of one piece, starting on a block boundary. Only
    /// the last block may be short. Every block is validated before the
    /// first file changes, then each file receives its whole share in one
    /// call. A failure leaves the blocks it touched uncovered and keeps
    /// coverage only for blocks written in full before it.
    pub(crate) fn write(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        let width = self.manifest.piece_length();
        let routes = self.mapping.writable(offset / width)?;
        let length = u64::try_from(bytes.len()).map_err(|_| StoreFailure::OutOfRange)?;
        let end = offset.checked_add(length).ok_or(StoreFailure::OutOfRange)?;
        if bytes.is_empty() || (end - 1) / width != offset / width {
            return Err(StoreFailure::OutOfRange);
        }
        let blocks = bytes
            .chunks(BLOCK as usize)
            .zip((offset..).step_by(BLOCK as usize));
        for (chunk, at) in blocks {
            routes.block(at, chunk)?;
        }
        let mut written = offset / BLOCK;
        for slice in routes.request(offset, bytes.len())?.slices() {
            let touched = slice.absolute.end.div_ceil(BLOCK);
            self.coverage.revoke(written..touched);
            let source = &bytes[slice.buffer];
            match slice.destination {
                Destination::Padding => {}
                Destination::Payload(file_id) => {
                    self.writer
                        .write_payload_at(file_id, slice.offset, source)?;
                }
                Destination::Boundary => {
                    self.writer
                        .write_boundary_at(self.boundary_index, slice.offset, source)?;
                }
            }
            // A block shared with the next file waits for that file too.
            let complete = match slice.absolute.end {
                last if last == end => touched,
                last => last / BLOCK,
            };
            self.coverage.grant(written..complete);
            written = complete;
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

    pub(crate) fn sync_pins(&mut self) -> Result<()> {
        self.writer.sync_pins()
    }

    pub(crate) fn flush(&mut self) -> Result<()> {
        self.writer.flush()
    }

    // Audit the installed payloads and base together. Detaching first
    // would lose the distinction between a missing pin and an alias.
    pub(crate) fn try_close(self) -> Result<ito_ports::files::GroupClosure<W>> {
        self.writer.try_close_for_retirement()
    }
}

#[cfg(test)]
mod tests;
