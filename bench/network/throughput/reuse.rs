//! Only the disposable v1 download window can discard a piece after hash
//! readback. It never grants playback, sharing, restart or reselection.

mod slots;
mod tests;

use ito_contracts::Host;
use ito_domain::{CreateAttempt, Download, FileId, Session, TaskId};
use ito_fs::{Root, WriteHandle};
use ito_libtorrent::Libtorrent;
use ito_ports::{
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    files::{ManagedDriver, ManagedPayload, ManagedWrite, Manifest},
    session::DriverSession,
    store::StoreFailure,
};
use slots::Slots;

const FILE: FileId = FileId::new(1).expect("only payload");
type Result<T> = std::result::Result<T, StoreFailure>;

pub(super) fn verify() {
    slots::verify();
    tests::verify();
}

pub(super) fn dispatch(
    host: &Host,
    driver: &Libtorrent<Reused>,
    task: TaskId,
    root: &Root,
) -> CreateAttempt {
    host.delivery(&Dispatch(driver))
        .dispatch_files(task, root)
        .expect("dispatch disposable writer")
}

struct Dispatch<'a>(&'a Libtorrent<Reused>);

impl DriverSession for Dispatch<'_> {
    fn session(&self) -> Session {
        self.0.session()
    }
}

impl CreateDriver for Dispatch<'_> {
    fn create(&self, attempt: CreateAttempt, download: Download) -> CreateEvidence {
        self.0.create(attempt, download)
    }

    fn inventory(
        &self,
        attempt: CreateAttempt,
    ) -> std::result::Result<CreateEvidence, InventoryRetry> {
        self.0.inventory(attempt)
    }
}

impl ManagedDriver<WriteHandle> for Dispatch<'_> {
    fn create_files(
        &self,
        attempt: CreateAttempt,
        download: Download,
        manifest: &Manifest,
        writer: WriteHandle,
    ) -> CreateEvidence {
        self.0
            .create_files(attempt, download, manifest, Reused::new(writer))
    }
}

enum Access {
    Pending,
    Installed(Slots),
    Retired,
    Failed(StoreFailure),
}

/// One disk worker owns the original base pins and at most one payload.
/// Cancellation discards unfinished pieces. Explicit close audits all pins,
/// including after a rejected transfer. Drop abandons the audit.
pub(super) struct Reused<W = WriteHandle> {
    writer: W,
    access: Access,
}

impl<W: ManagedWrite> Reused<W> {
    fn new(writer: W) -> Self {
        Self {
            writer,
            access: Access::Pending,
        }
    }

    // Keep the first error visible through retirement even when the host
    // never pumps during sampling or a later flush succeeds.
    fn record(&mut self, outcome: Result<()>) -> Result<()> {
        if let Access::Failed(error) = self.access {
            return Err(error);
        }
        if let Err(error) = outcome {
            self.access = Access::Failed(error);
        }
        outcome
    }

    fn transfer(
        &mut self,
        file: FileId,
        copy: impl FnOnce(&mut Slots, &mut W) -> Result<()>,
    ) -> Result<()> {
        let result = match &mut self.access {
            Access::Installed(slots) if file == FILE => copy(slots, &mut self.writer),
            _ => Err(StoreFailure::Unauthorized),
        };
        self.record(result)
    }
}

impl<W: ManagedWrite> ManagedWrite for Reused<W> {
    type Payload = W::Payload;

    fn base_count(&self) -> usize {
        self.writer.base_count()
    }

    fn has_boundary(&self, index: usize) -> bool {
        self.writer.has_boundary(index)
    }

    fn has_payloads(&self) -> bool {
        self.writer.has_payloads()
    }

    fn install_payloads(&mut self, payloads: Self::Payload) -> Result<()> {
        if !matches!(self.access, Access::Pending) || !payloads.matches(&[FILE]) {
            let retired = self.writer.detach_payloads().and(payloads.close());
            return self.record(retired.and(Err(StoreFailure::Unauthorized)));
        }
        let installed = self.writer.install_payloads(payloads);
        self.record(installed)?;
        self.access = Access::Installed(Slots::new());
        Ok(())
    }

    fn detach_payloads(&mut self) -> Result<()> {
        let detached = self.writer.detach_payloads();
        self.record(detached)?;
        self.access = Access::Retired;
        Ok(())
    }

    fn read_payload_at(&mut self, file: FileId, offset: u64, bytes: &mut [u8]) -> Result<()> {
        self.transfer(file, |slots, writer| {
            slots.read(offset, bytes.len(), |at| {
                writer.read_payload_at(file, at, bytes)
            })
        })
        .inspect_err(|_| bytes.fill(0))
    }

    fn write_payload_at(&mut self, file: FileId, offset: u64, bytes: &[u8]) -> Result<()> {
        self.transfer(file, |slots, writer| {
            slots.write(offset, bytes.len(), |at| {
                writer.write_payload_at(file, at, bytes)
            })
        })
    }

    fn read_boundary_at(&mut self, _: usize, _: u64, bytes: &mut [u8]) -> Result<()> {
        bytes.fill(0);
        self.record(Err(StoreFailure::Unauthorized))
    }

    fn write_boundary_at(&mut self, _: usize, _: u64, _: &[u8]) -> Result<()> {
        self.record(Err(StoreFailure::Unauthorized))
    }

    fn flush(&mut self) -> Result<()> {
        let flushed = self.writer.flush();
        self.record(flushed)
    }

    fn close(self) -> Result<()> {
        let closed = self.writer.close();
        match self.access {
            Access::Failed(error) => Err(error),
            Access::Pending | Access::Installed(_) | Access::Retired => closed,
        }
    }
}
