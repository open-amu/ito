//! The owner keeps the real pins. Only successful payload writes advance
//! the byte counter. Report batch order only after the writer closes.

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
    batches: Option<Batches>,
}

impl Timed {
    pub(super) fn new(
        files: WriteHandle,
        events: SyncSender<Event>,
        wake: SyncSender<u64>,
        count: usize,
        file_bytes: u64,
    ) -> Self {
        Self {
            files,
            events,
            wake,
            written: 0,
            batches: (count > 1).then(|| Batches::new(count, file_bytes)),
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

    fn check_pins(&self) -> Result<()> {
        self.files.check_pins()
    }

    fn is_lease_pending(&self) -> bool {
        self.files.is_lease_pending()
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

    fn invalidate_payload_audit(&mut self, file_id: FileId) {
        self.files.invalidate_payload_audit(file_id);
    }

    fn invalidate_boundary_audit(&mut self, index: usize) {
        self.files.invalidate_boundary_audit(index);
    }

    fn read_payload_at(&mut self, id: FileId, at: u64, data: &mut [u8]) -> Result<()> {
        self.files.read_payload_at(id, at, data)
    }

    fn write_payload_at(&mut self, id: FileId, at: u64, data: &[u8]) -> Result<()> {
        self.files.write_payload_at(id, at, data)?;
        self.written += data.len() as u64;
        if let Some(batches) = &mut self.batches {
            batches.record(id, data.len() as u64, self.written);
        }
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
        if let Some(batches) = self.batches {
            batches.report();
        }
        Ok(())
    }
}

// Mirror Pin::take_batch on successful writes. The remainder stays with
// the file across foreground flushes. No production instrumentation or I/O
// on the timed path. Drop discards at most 512 requests on failure.
const BATCH: u64 = 8 << 20;

struct Batches {
    file_bytes: u64,
    totals: Vec<u64>,
    requests: Vec<(u64, FileId)>,
}

impl Batches {
    fn new(count: usize, file_bytes: u64) -> Self {
        Self {
            file_bytes,
            totals: vec![0; count],
            requests: Vec::with_capacity(count * (file_bytes / BATCH) as usize),
        }
    }

    fn record(&mut self, file_id: FileId, bytes: u64, written: u64) {
        let total = &mut self.totals[(file_id.get() - 1) as usize];
        let previous = *total / BATCH;
        *total += bytes;
        assert!(*total <= self.file_bytes && bytes <= BATCH);
        if *total / BATCH > previous {
            self.requests.push((written, file_id));
        }
    }

    fn report(self) {
        assert!(self.totals.iter().all(|&n| n == self.file_bytes));
        let switches = self
            .requests
            .windows(2)
            .filter(|w| w[0].1 != w[1].1)
            .count();
        println!("batches {} {switches}", self.requests.len());
        for (written, file_id) in self.requests {
            println!("batch {written} {}", file_id.get());
        }
    }
}
