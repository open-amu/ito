//! Exercise the real first disk ticket after the dispatch grant. Take
//! the one-shot operation before entering the driver, never under a lock.

use crate::{Driver, Shared};
use ito_domain::{CreateAttempt, Download, Session};
use ito_fs::WriteHandle;
use ito_ports::{
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    files::{ManagedDriver, Manifest},
    session::DriverSession,
    sources::ContentId,
};

pub(crate) struct Dispatch<'a>(pub(crate) &'a Driver, pub(crate) &'a Shared);

impl DriverSession for Dispatch<'_> {
    fn session(&self) -> Session {
        self.0.session()
    }
}

impl CreateDriver for Dispatch<'_> {
    fn create(&self, attempt: CreateAttempt, download: Download) -> CreateEvidence {
        self.0.create(attempt, download)
    }

    fn inventory(&self, attempt: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        self.0.inventory(attempt)
    }
}

impl ManagedDriver<WriteHandle> for Dispatch<'_> {
    fn content_id(&self) -> Option<ContentId> {
        self.0.content_id()
    }

    fn create_files(
        &self,
        attempt: CreateAttempt,
        download: Download,
        manifest: &Manifest,
        handle: WriteHandle,
    ) -> CreateEvidence {
        let action = self.1.before_create.lock().expect("dispatch").take();
        if let Some(action) = action {
            action();
        }
        self.0.create_files(attempt, download, manifest, handle)
    }
}
