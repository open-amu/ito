//! Validate every native block before either writing the transfer or
//! granting coverage for a copy just read from the installed pins.

use super::{BLOCK, Destination, ManagedDisk, ManagedWrite, Mapping, Result, Routes, StoreFailure};

impl<W: ManagedWrite> ManagedDisk<W> {
    /// Native write tickets for an already pinned copy only authorize
    /// hash reads. A different piece must still reach its destination.
    pub(crate) fn write_candidate(&mut self, index: u32, offset: u64, bytes: &[u8]) -> Result<()> {
        if offset / self.manifest.piece_length() != u64::from(index) {
            return self.write(offset, bytes);
        }
        let (_, end) =
            Self::validate_write(&self.mapping, self.manifest.piece_length(), offset, bytes)?;
        self.coverage.grant(offset / BLOCK..end.div_ceil(BLOCK));
        Ok(())
    }

    /// Write whole blocks of one piece, starting on a block boundary. Only
    /// the last block may be short. Every block is validated before the
    /// first file changes, then each file receives its whole share in one
    /// call. A failure leaves the blocks it touched uncovered and keeps
    /// coverage only for blocks written in full before it.
    pub(crate) fn write(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        let (routes, end) =
            Self::validate_write(&self.mapping, self.manifest.piece_length(), offset, bytes)?;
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

    fn validate_write<'a>(
        mapping: &'a Mapping,
        width: u64,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(&'a Routes, u64)> {
        let routes = mapping.writable(offset / width)?;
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
        Ok((routes, end))
    }
}
