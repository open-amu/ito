//! Keep foreground transfers on the original pins. A failed background
//! flush invalidates further I/O on the entire writer.

use ito_ports::{files::FileId, store::StoreFailure};

use super::{Access, Container, PayloadHandle, Pin, Place, Result, WriteHandle};

impl WriteHandle {
    pub(super) fn touch(&mut self, place: Place, writing: bool) -> Result<()> {
        let (container, payloads) = match self.payloads.as_mut() {
            Some(payloads) => (
                if matches!(place, Place::Base(_)) {
                    &self.container
                } else {
                    &payloads.container
                },
                payloads.files.as_mut_slice(),
            ),
            None => (&self.container, &mut [][..]),
        };
        let touched = self.window.touch(
            place,
            container,
            Access::Write,
            writing,
            &mut self.files,
            payloads,
        );
        self.checked(touched)?;
        if writing {
            self.changed.insert(place);
        }
        Ok(())
    }

    pub(super) fn select(
        &mut self,
        file_id: FileId,
        writing: bool,
        range: Option<(u64, usize)>,
    ) -> Result<usize> {
        let slot = self
            .payloads
            .as_ref()
            .ok_or(StoreFailure::Unauthorized)?
            .slot(file_id)?;
        if let Some((offset, bytes)) = range {
            crate::pin::check_range(offset, bytes)?;
        }
        self.touch(Place::Payload(slot), writing)?;
        Ok(slot)
    }

    pub(super) fn selected(
        payloads: &mut Option<PayloadHandle>,
        slot: usize,
    ) -> Result<(&mut Pin<FileId>, &Container)> {
        let group = payloads.as_mut().ok_or(StoreFailure::Unauthorized)?;
        Ok((&mut group.files[slot], &group.container))
    }

    /// Read exactly from a boundary file by its base manifest ordinal.
    /// Failure clears the whole buffer, including any partial read. Check
    /// coverage and identity before retrying a short read (Unavailable).
    pub fn read_boundary_at(&mut self, index: usize, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.check_writeback()
            .and_then(|()| self.touch(Place::Base(index), false))
            .and_then(|()| self.files.get_mut(index).ok_or(StoreFailure::OutOfRange))
            .and_then(|file| file.read_at(&self.container, offset, bytes))
            .inspect_err(|_| bytes.fill(0))
    }

    /// Write exactly to a boundary file by its base manifest ordinal.
    /// On OutputFull or OutcomeUnknown invalidate coverage and recheck.
    pub fn write_boundary_at(&mut self, index: usize, offset: u64, bytes: &[u8]) -> Result<()> {
        self.check_writeback()?;
        self.touch(Place::Base(index), true)?;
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
            .and_then(|()| self.select(file_id, false, Some((offset, bytes.len()))))
            .and_then(|slot| Self::selected(&mut self.payloads, slot))
            .and_then(|(file, container)| file.read_at(container, offset, bytes))
            .inspect_err(|_| bytes.fill(0))
    }

    /// Write exactly to a currently installed payload at a file-relative
    /// offset. On OutputFull or OutcomeUnknown invalidate coverage and recheck.
    pub fn write_payload_at(&mut self, file_id: FileId, offset: u64, bytes: &[u8]) -> Result<()> {
        self.check_writeback()?;
        let slot = self.select(file_id, true, Some((offset, bytes.len())))?;
        let (file, container) = Self::selected(&mut self.payloads, slot)?;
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
