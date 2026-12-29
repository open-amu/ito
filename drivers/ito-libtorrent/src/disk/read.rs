//! Ordinary reads require block coverage. A restart candidate can bypass
//! that check only on its way to the independent whole-piece verifier.

use super::{
    Destination, ManagedDisk, ManagedWrite, Mapping, Result, StoreFailure, routing::Transfer,
};

impl<W: ManagedWrite> ManagedDisk<W> {
    pub(crate) fn check_pins(&self) -> Result<()> {
        self.writer.check_pins()
    }

    pub(crate) fn is_lease_pending(&self) -> bool {
        self.writer.is_lease_pending()
    }

    /// A request may read part of a block or several blocks of one piece.
    /// A later error must not expose bytes already read from another member.
    pub(crate) fn read(&mut self, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.read_exact(offset, bytes)
            .inspect_err(|_| bytes.fill(0))
    }

    // A volume may return between an unavailable read and the audit.
    // Probe the same range once through the same pins. Never deliver the
    // probe or replay a native request. The original ticket still fails.
    pub(crate) fn read_failure_persists(&mut self, offset: u64, bytes: &mut [u8]) -> bool {
        if self.check_pins().is_err() {
            return false;
        }
        let result = self.read(offset, bytes);
        bytes.fill(0);
        result == Err(StoreFailure::Unavailable) && self.check_pins().is_ok()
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
        transfer.copy_from(&mut self.writer, self.boundary_index, bytes)
    }

    /// A short physical slice rules out this candidate after a pin audit.
    /// A hole inside EOF or a pin with unknown length still needs a read.
    pub(crate) fn candidate_ends_early(&self, index: u32) -> Result<bool> {
        let Mapping::Installed(routes) = &self.mapping else {
            return Err(StoreFailure::Unauthorized);
        };
        for slice in routes.piece(index)?.slices() {
            let length = match slice.destination {
                Destination::Payload(file_id) => self.writer.payload_length(file_id)?,
                Destination::Boundary => self.writer.boundary_length(self.boundary_index)?,
                Destination::Padding => continue,
            };
            let end = slice
                .offset
                .checked_add(slice.absolute.end - slice.absolute.start)
                .ok_or(StoreFailure::OutOfRange)?;
            if length.is_some_and(|eof| eof < end) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Only the restart verifier may inspect bytes without block coverage.
    /// A successful copy is still not readable. The picker must ingest and
    /// hash this whole piece through the normal disk worker first.
    pub(crate) fn read_candidate(&mut self, index: u32) -> Result<Vec<u8>> {
        let Mapping::Installed(routes) = &self.mapping else {
            return Err(StoreFailure::Unauthorized);
        };
        let transfer = routes.piece(index)?;
        let mut bytes = vec![0; transfer.len()];
        transfer.copy_from(&mut self.writer, self.boundary_index, &mut bytes)?;
        Ok(bytes)
    }
}

impl Transfer<'_> {
    fn copy_from(
        &self,
        writer: &mut impl ManagedWrite,
        boundary: usize,
        bytes: &mut [u8],
    ) -> Result<()> {
        for slice in self.slices() {
            let target = &mut bytes[slice.buffer];
            match slice.destination {
                Destination::Padding => target.fill(0),
                Destination::Payload(file_id) => {
                    writer.read_payload_at(file_id, slice.offset, target)?
                }
                Destination::Boundary => writer.read_boundary_at(boundary, slice.offset, target)?,
            }
        }
        Ok(())
    }
}
