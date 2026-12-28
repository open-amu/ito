//! Preserve the real delivery transaction when a benchmark needs to wrap
//! the writer. Only the handle from the original dispatch may cross over.

use ito_domain::{CreateAttempt, Download, Session};
use ito_fs::WriteHandle;
use ito_libtorrent::Libtorrent;
use ito_ports::{
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    files::{ManagedDriver, ManagedWrite, Manifest},
    session::DriverSession,
};

pub(super) struct Dispatch<'a, W: ManagedWrite>(
    pub(super) &'a Libtorrent<W>,
    pub(super) &'a dyn Fn(WriteHandle) -> W,
);

impl<W: ManagedWrite> DriverSession for Dispatch<'_, W> {
    fn session(&self) -> Session {
        self.0.session()
    }
}

impl<W: ManagedWrite> CreateDriver for Dispatch<'_, W> {
    fn create(&self, attempt: CreateAttempt, download: Download) -> CreateEvidence {
        self.0.create(attempt, download)
    }

    fn inventory(&self, attempt: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        self.0.inventory(attempt)
    }
}

impl<W: ManagedWrite> ManagedDriver<WriteHandle> for Dispatch<'_, W> {
    fn content_id(&self) -> Option<ito_ports::sources::ContentId> {
        self.0.content_id()
    }

    fn create_files(
        &self,
        attempt: CreateAttempt,
        download: Download,
        manifest: &Manifest,
        writer: WriteHandle,
    ) -> CreateEvidence {
        self.0
            .create_files(attempt, download, manifest, (self.1)(writer))
    }
}
