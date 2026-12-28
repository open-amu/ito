//! Fail the second native verification at a single ticket. The staged
//! read and the first submission must both succeed.

use super::{FileId, ManagedPayload, ManagedWrite, StoreFailure};

type Result<T> = std::result::Result<T, StoreFailure>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fault {
    Read,
    Write,
    UncertainWrite,
    Sync,
    Close,
}

impl Fault {
    pub(super) fn cause(self) -> StoreFailure {
        match self {
            Self::UncertainWrite => StoreFailure::OutcomeUnknown,
            Self::Write | Self::Read | Self::Sync | Self::Close => StoreFailure::Unauthorized,
        }
    }
}

pub(super) struct Pins;

impl ManagedPayload for Pins {
    fn matches(&self, files: &[FileId]) -> bool {
        files == [FileId::new(1).expect("only payload")]
    }

    fn close(self) -> Result<()> {
        Ok(())
    }
}

pub(super) struct Writer {
    fault: Fault,
    group: Option<Pins>,
    writes: usize,
}

impl Writer {
    pub(super) fn new(fault: Fault) -> Self {
        Self {
            fault,
            group: None,
            writes: 0,
        }
    }
}

impl ManagedWrite for Writer {
    type Payload = Pins;

    fn base_count(&self) -> usize {
        1
    }
    fn has_boundary(&self, index: usize) -> bool {
        index == 0
    }
    fn has_payloads(&self) -> bool {
        self.group.is_some()
    }

    fn install_payloads(&mut self, pins: Pins) -> Result<()> {
        self.detach_payloads()?;
        self.group = Some(pins);
        Ok(())
    }

    fn detach_payloads(&mut self) -> Result<()> {
        self.group.take().map_or(Ok(()), ManagedPayload::close)
    }

    fn read_payload_at(&mut self, _: FileId, _: u64, bytes: &mut [u8]) -> Result<()> {
        assert!(self.writes > 0);
        if self.writes == 2 && self.fault == Fault::Read {
            bytes.fill(0);
            return Err(self.fault.cause());
        }
        bytes.copy_from_slice(b"a");
        Ok(())
    }

    fn write_payload_at(&mut self, _: FileId, _: u64, bytes: &[u8]) -> Result<()> {
        assert_eq!(bytes, b"a");
        self.writes += 1;
        if self.writes == 1 || self.fault == Fault::Read {
            return Ok(());
        }
        Err(self.fault.cause())
    }

    fn read_boundary_at(&mut self, _: usize, _: u64, _: &mut [u8]) -> Result<()> {
        unreachable!()
    }
    fn write_boundary_at(&mut self, _: usize, _: u64, _: &[u8]) -> Result<()> {
        unreachable!()
    }
    fn flush(&mut self) -> Result<()> {
        if self.fault == Fault::Sync && self.writes == 2 {
            return Err(StoreFailure::OutcomeUnknown);
        }
        Ok(())
    }
    fn close(self) -> Result<()> {
        assert_eq!(self.writes, 2);
        assert!(!self.has_payloads());
        if self.fault == Fault::Close {
            return Err(StoreFailure::OutcomeUnknown);
        }
        Ok(())
    }
}
