//! Keep foreground transfers on the original pins. A failed background
//! flush invalidates further I/O on the entire writer.

use ito_ports::{files::FileId, store::StoreFailure};

use super::{Result, WriteHandle};

impl WriteHandle {
    /// Read exactly from a boundary file by its base manifest ordinal.
    /// Failure clears the whole buffer, including any partial read. Check
    /// coverage and identity before retrying a short read (Unavailable).
    pub fn read_boundary_at(&mut self, index: usize, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.check_writeback()
            .and_then(|()| self.files.get_mut(index).ok_or(StoreFailure::OutOfRange))
            .and_then(|file| file.read_at(&self.container, offset, bytes))
            .inspect_err(|_| bytes.fill(0))
    }

    /// Write exactly to a boundary file by its base manifest ordinal.
    /// On OutcomeUnknown, invalidate coverage and verify before retrying.
    pub fn write_boundary_at(&mut self, index: usize, offset: u64, bytes: &[u8]) -> Result<()> {
        self.check_writeback()?;
        let file = self.files.get_mut(index).ok_or(StoreFailure::OutOfRange)?;
        file.write_at(&self.container, offset, bytes)?;
        #[cfg(windows)]
        self.writeback.written(file, &self.container, bytes.len())?;
        Ok(())
    }

    /// Read exactly from a currently installed payload at a file-relative
    /// offset. Failure clears the whole buffer. Recheck coverage and identity
    /// before retrying a short read (Unavailable).
    pub fn read_payload_at(
        &mut self,
        file_id: FileId,
        offset: u64,
        bytes: &mut [u8],
    ) -> Result<()> {
        self.check_writeback()
            .and_then(|()| Self::selected(&mut self.payloads, file_id))
            .and_then(|(file, container)| file.read_at(container, offset, bytes))
            .inspect_err(|_| bytes.fill(0))
    }

    /// Write exactly to a currently installed payload at a file-relative
    /// offset. On OutcomeUnknown, invalidate coverage and verify before retrying.
    pub fn write_payload_at(&mut self, file_id: FileId, offset: u64, bytes: &[u8]) -> Result<()> {
        self.check_writeback()?;
        let (file, container) = Self::selected(&mut self.payloads, file_id)?;
        file.write_at(container, offset, bytes)?;
        #[cfg(windows)]
        self.writeback.written(file, container, bytes.len())?;
        Ok(())
    }
}

#[cfg(windows)]
impl super::writeback::Writeback {
    fn written<K: Copy + Into<crate::container::Member>>(
        &mut self,
        file: &mut crate::pin::Pin<K>,
        container: &crate::container::Container,
        length: usize,
    ) -> Result<()> {
        if let Some(object) = file.take_batch(length)? {
            self.request(object, || file.open_for_writeback(container))?;
        }
        Ok(())
    }
}
