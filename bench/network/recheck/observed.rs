//! Interpose only on managed I/O. A candidate becomes measurable at
//! staging, replacement of the pinned group and actual replay reads.

use crate::{Scenario, Stage, TIMEOUT};
use ito_fs::{PayloadHandle, WriteHandle};
use ito_ports::{
    files::{FileId, ManagedWrite},
    store::StoreFailure,
};
use std::{
    sync::{
        Arc, OnceLock,
        mpsc::{Receiver, SyncSender},
    },
    time::Instant,
};

type Result<T> = std::result::Result<T, StoreFailure>;

/// One bounded signal each way, owned by the trial until completion or
/// interruption. Closing either pipe cancels the corresponding wait.
pub(super) struct Barrier {
    pub(super) target: Stage,
    pub(super) reached: SyncSender<()>,
    pub(super) release: Receiver<()>,
    pub(super) closed: Arc<OnceLock<Instant>>,
}

pub(super) struct Observed {
    writer: WriteHandle,
    barrier: Barrier,
    replay: Option<u64>,
    expected: u64,
    signaled: bool,
}

impl Observed {
    pub(super) fn new(writer: WriteHandle, barrier: Barrier, scenario: Scenario) -> Self {
        Self {
            writer,
            barrier,
            replay: None,
            expected: 2 * scenario.retained_bytes(),
            signaled: false,
        }
    }

    fn signal(&mut self, stage: Stage) -> Result<()> {
        if !self.signaled && self.barrier.target == stage {
            self.signaled = true;
            self.barrier
                .reached
                .send(())
                .map_err(|_| StoreFailure::Closed)?;
            if stage != Stage::Complete {
                self.barrier
                    .release
                    .recv_timeout(TIMEOUT)
                    .map_err(|_| StoreFailure::Closed)?;
            }
        }
        Ok(())
    }

    fn read(&mut self, bytes: usize) -> Result<()> {
        let Some(previous) = self.replay else {
            return Ok(());
        };
        if previous == 0 {
            self.signal(Stage::Recheck)?;
        }
        // One read builds the candidate, another feeds the native digest.
        // Wait for both so readback cannot advance the owner through the run.
        let total = previous
            .checked_add(bytes as u64)
            .ok_or(StoreFailure::OutOfRange)?;
        if total > self.expected {
            return Err(StoreFailure::InvalidPlan);
        }
        self.replay = Some(total);
        if total == self.expected {
            self.signal(Stage::Complete)?;
        }
        Ok(())
    }
}

impl ManagedWrite for Observed {
    type Payload = PayloadHandle;
    fn base_count(&self) -> usize {
        self.writer.base_count()
    }
    fn has_boundary(&self, index: usize) -> bool {
        self.writer.has_boundary(index)
    }
    fn has_payloads(&self) -> bool {
        self.writer.has_payloads()
    }

    fn check_pins(&self) -> Result<()> {
        self.writer.check_pins()
    }

    fn is_lease_pending(&self) -> bool {
        self.writer.is_lease_pending()
    }

    fn install_payloads(&mut self, payloads: PayloadHandle) -> Result<()> {
        if !self.writer.has_payloads() {
            return self.writer.install_payloads(payloads);
        }
        // The native picker has reset, but neither new coverage nor
        // replacement handle custody has been established.
        self.signal(Stage::Reset)?;
        self.writer.install_payloads(payloads)?;
        self.replay = Some(0);
        if self.expected == 0 {
            self.signal(Stage::Complete)?;
        }
        Ok(())
    }

    fn detach_payloads(&mut self) -> Result<()> {
        self.writer.detach_payloads()
    }

    fn invalidate_payload_audit(&mut self, file_id: FileId) {
        self.writer.invalidate_payload_audit(file_id);
    }

    fn invalidate_boundary_audit(&mut self, index: usize) {
        self.writer.invalidate_boundary_audit(index);
    }

    fn read_payload_at(&mut self, file: FileId, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.writer.read_payload_at(file, offset, bytes)?;
        self.read(bytes.len()).inspect_err(|_| bytes.fill(0))
    }

    fn read_boundary_at(&mut self, index: usize, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.writer.read_boundary_at(index, offset, bytes)?;
        self.read(bytes.len()).inspect_err(|_| bytes.fill(0))
    }

    fn write_payload_at(&mut self, file: FileId, offset: u64, bytes: &[u8]) -> Result<()> {
        self.writer.write_payload_at(file, offset, bytes)
    }

    fn write_boundary_at(&mut self, index: usize, offset: u64, bytes: &[u8]) -> Result<()> {
        self.writer.write_boundary_at(index, offset, bytes)?;
        // The initial choice includes every original file. Before reset,
        // only the retiring edge can cause a boundary write.
        if self.replay.is_none() {
            self.signal(Stage::Staging)?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        self.writer.flush()
    }
    fn close(self) -> Result<()> {
        self.writer.close()?;
        self.barrier.closed.set(Instant::now()).expect("one writer");
        Ok(())
    }
}
