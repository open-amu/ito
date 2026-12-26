//! The owner keeps the real pins. Only successful payload writes advance
//! the byte counter. No measurement waits for a reader or writes to a pipe.

use ito_domain::FileId;
use ito_fs::{PayloadHandle, WriteHandle};
use ito_ports::{files::ManagedWrite, store::StoreFailure};
use std::{sync::mpsc::SyncSender, time::Instant};

type Result<T> = std::result::Result<T, StoreFailure>;
pub(super) type Event = (&'static str, Instant, Instant, u64);

/// One disk owner until explicit close. Drop abandons the pins on failure.
/// The supervisor drains at most 32 events after close. The playback thread
/// can have one outstanding wakeup and drops its receiver on retirement.
pub(super) struct Timed {
    files: WriteHandle,
    events: SyncSender<Event>,
    wake: SyncSender<u64>,
    written: u64,
}

impl Timed {
    pub(super) fn new(
        files: WriteHandle,
        events: SyncSender<Event>,
        wake: SyncSender<u64>,
    ) -> Self {
        Self {
            files,
            events,
            wake,
            written: 0,
        }
    }

    fn record(&self, kind: &'static str, start: Instant) {
        self.events
            .try_send((kind, start, Instant::now(), self.written))
            .expect("disk trace capacity");
    }
}

impl ManagedWrite for Timed {
    type Payload = PayloadHandle;

    fn base_count(&self) -> usize {
        self.files.base_count()
    }

    fn has_boundary(&self, index: usize) -> bool {
        self.files.has_boundary(index)
    }

    fn has_payloads(&self) -> bool {
        self.files.has_payloads()
    }

    fn install_payloads(&mut self, group: PayloadHandle) -> Result<()> {
        self.files.install_payloads(group)
    }

    fn detach_payloads(&mut self) -> Result<()> {
        let start = Instant::now();
        self.files.detach_payloads()?;
        self.record("detach", start);
        Ok(())
    }

    fn read_payload_at(&mut self, id: FileId, at: u64, data: &mut [u8]) -> Result<()> {
        self.files.read_payload_at(id, at, data)
    }

    fn write_payload_at(&mut self, id: FileId, at: u64, data: &[u8]) -> Result<()> {
        self.files.write_payload_at(id, at, data)?;
        self.written += data.len() as u64;
        Ok(())
    }

    fn read_boundary_at(&mut self, index: usize, at: u64, data: &mut [u8]) -> Result<()> {
        self.files.read_boundary_at(index, at, data)
    }

    fn write_boundary_at(&mut self, index: usize, at: u64, data: &[u8]) -> Result<()> {
        self.files.write_boundary_at(index, at, data)
    }

    fn flush(&mut self) -> Result<()> {
        // Starting an additional seek near a flush does not prove overlap.
        // The supervisor intersects the measured intervals afterwards.
        if self.written != 0 {
            let _ = self.wake.try_send(self.written);
        }
        let start = Instant::now();
        self.files.flush()?;
        self.record("flush", start);
        Ok(())
    }

    fn close(self) -> Result<()> {
        let start = Instant::now();
        self.files.close()?;
        self.events
            .try_send(("close", start, Instant::now(), self.written))
            .expect("close trace");
        Ok(())
    }
}
