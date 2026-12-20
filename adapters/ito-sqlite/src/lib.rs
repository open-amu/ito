//! Transactional storage for one local Ito profile.
//!
//! Open a [`SqliteStore`] in the intended [`OpenMode`]. The host issues grants
//! and request windows. Inject the shared store through
//! [`ito_ports::acceptance::AcceptanceStore`]. Call [`SqliteStore::close`] to drain
//! the writer before replacing the file. No method invokes a download driver.
#![forbid(unsafe_code)]

mod authority;
mod commit;
mod control;
mod delivery;
mod error;
mod open;
mod projection;
mod quota;
mod reader;
mod recovery;
mod writer;

use ito_ports::clock::Clock;
use rusqlite::Connection;
use std::{path::Path, sync::Arc};

pub use error::StoreError;
pub use open::OpenMode;
pub use projection::InventoryTicket;
type Result<T> = std::result::Result<T, StoreError>;

/// The host shares one store per profile through `Arc`. Each store owns one
/// writer thread with 64 waiting jobs and one exclusive read-only connection
/// shared by reads and backups. Admitted calls run synchronously to completion.
/// Use [`Self::close`] to drain work and release the profile lock. Dropping
/// the final handle is a synchronous fallback.
pub struct SqliteStore {
    // Field order drains the writer before Drop releases the profile lock.
    writer: writer::Writer,
    reader: reader::Reader,
    clock: Arc<dyn Clock + Send + Sync>,
}

impl SqliteStore {
    /// Open a profile on local storage. A second writer fails with [`StoreError::Busy`].
    /// Creation is explicit. Ordinary startup never initializes missing data.
    pub fn open(
        path: &Path,
        mode: OpenMode,
        clock: impl Clock + Send + Sync + 'static,
    ) -> Result<Self> {
        let path = open::local_path(path)?;
        let owner = writer::lock(&path)?;
        let mut db = writer::WriteConnection::new(open::writer(&path, mode)?)?;
        db.transaction(recovery::restart, rusqlite::Transaction::commit)?;
        let reader = reader::Reader::new(open::reader(&path)?, owner);
        let writer = writer::Writer::start(db)?;
        Ok(Self {
            reader,
            writer,
            clock: Arc::new(clock),
        })
    }

    /// Publish a consistent, isolated backup. Only restore mode may activate it.
    /// Wait for the shared reader. A started backup cannot be cancelled.
    /// An ordinary error leaves the connection available for another backup.
    pub fn backup(&self, destination: &Path) -> Result<()> {
        self.writer.check_open()?;
        self.reader.with(|db| open::backup(db, destination))
    }

    /// Stop admissions, drain admitted writes and wait for the current read
    /// or backup. Repeated closes are safe. A reader interrupted by a panic
    /// cannot be reused and reports [`StoreError::Closed`] during shutdown.
    pub fn close(&self) -> Result<()> {
        let result = self.writer.close();
        self.reader.close()?;
        result
    }

    fn read<T>(&self, query: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.writer.check_open()?;
        self.reader.with(|db| {
            let tx = db.transaction()?;
            let result = query(&tx)?;
            tx.commit()?;
            Ok(result)
        })
    }
}
