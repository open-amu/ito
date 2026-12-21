//! Ordinary reads require block coverage. A restart candidate can bypass
//! that check only on its way to the independent whole-piece verifier.

use super::{
    Destination, ManagedDisk, ManagedWrite, Mapping, Result, StoreFailure, routing::Transfer,
};

impl<W: ManagedWrite> ManagedDisk<W> {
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
        transfer.copy_from(&mut self.writer, self.boundary_index, bytes)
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
