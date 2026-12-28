//! A disk driver receives only positional transfers on the original pins.
//! Keep legacy appends and root attachment outside its capability.

use ito_ports::files::{ClosedGroup, FileId, ManagedWrite};

use super::{PayloadHandle, Pin, Result, WriteHandle};

impl ManagedWrite for WriteHandle {
    type Payload = PayloadHandle;

    fn base_count(&self) -> usize {
        self.files.len()
    }

    fn has_boundary(&self, index: usize) -> bool {
        self.files.get(index).is_some_and(Pin::supports_offsets)
    }

    fn has_payloads(&self) -> bool {
        self.has_payloads()
    }

    fn install_payloads(&mut self, payloads: Self::Payload) -> Result<()> {
        self.install_payloads(payloads)
    }

    fn detach_payloads(&mut self) -> Result<()> {
        self.detach_payloads()
    }

    fn read_payload_at(&mut self, file_id: FileId, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.read_payload_at(file_id, offset, bytes)
    }

    fn write_payload_at(&mut self, file_id: FileId, offset: u64, bytes: &[u8]) -> Result<()> {
        self.write_payload_at(file_id, offset, bytes)
    }

    fn read_boundary_at(&mut self, index: usize, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.read_boundary_at(index, offset, bytes)
    }

    fn write_boundary_at(&mut self, index: usize, offset: u64, bytes: &[u8]) -> Result<()> {
        self.write_boundary_at(index, offset, bytes)
    }

    fn sync_pins(&mut self) -> Result<()> {
        self.sync_all()?;
        if self.container.is_missing()? {
            return Ok(());
        }
        self.audit_base()
    }

    fn flush(&mut self) -> Result<()> {
        self.flush()
    }

    fn close_for_retirement(mut self) -> Result<ClosedGroup> {
        self.sync_all().and(self.stop_writeback())?;
        if self.container.is_missing()? {
            return Ok(ClosedGroup::MissingContainer);
        }
        self.audit()?;
        Ok(ClosedGroup::Verified)
    }

    fn close(self) -> Result<()> {
        self.close()
    }
}
