//! Transactional storage for one local Ito profile.
//!
//! Open a [`SqliteStore`] in the intended [`OpenMode`]. The host issues grants
//! and request windows. Inject the shared store through
//! [`ito_ports::store::AcceptanceStore`]. Call [`SqliteStore::close`] to drain
//! the writer before replacing the file. No method invokes a download driver.
#![forbid(unsafe_code)]

mod authority;
mod commit;
mod delivery;
mod error;
mod open;
mod projection;
mod quota;
mod writer;

use ito_ports::clock::Clock;
use rusqlite::Connection;
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

pub use error::StoreError;
pub use open::OpenMode;
pub use projection::InventoryTicket;
type Result<T> = std::result::Result<T, StoreError>;

/// One bounded writer and one independent, read-only connection. Share the
/// store with `Arc`. Only the trusted host should hold the administrative API.
pub struct SqliteStore {
    // Field order drains the writer before Drop releases the profile lock.
    writer: writer::Writer,
    reader: Mutex<Option<Reader>>,
    clock: Arc<dyn Clock + Send + Sync>,
}

struct Reader {
    db: Connection,
    _owner: std::fs::File,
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
        let mut db = open::writer(&path, mode)?;
        writer::transaction(
            &mut db,
            projection::recover_inventory,
            rusqlite::Transaction::commit,
        )?;
        let reader = Mutex::new(Some(Reader {
            db: open::reader(&path)?,
            _owner: owner,
        }));
        let writer = writer::Writer::start(db)?;
        Ok(Self {
            reader,
            writer,
            clock: Arc::new(clock),
        })
    }

    /// Publish a consistent, isolated backup. Only restore mode may activate it.
    pub fn backup(&self, destination: &Path) -> Result<()> {
        self.writer.check_open()?;
        let reader = self.reader.lock().map_err(|_| StoreError::Closed)?;
        open::backup(&reader.as_ref().ok_or(StoreError::Closed)?.db, destination)
    }

    /// Drain admitted work and release both connections. Idempotent.
    pub fn close(&self) -> Result<()> {
        let result = self.writer.close();
        self.reader.lock().map_err(|_| StoreError::Closed)?.take();
        result
    }

    fn read<T>(&self, query: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.writer.check_open()?;
        let mut reader = self.reader.lock().map_err(|_| StoreError::Closed)?;
        let tx = reader
            .as_mut()
            .ok_or(StoreError::Closed)?
            .db
            .transaction()?;
        let result = query(&tx)?;
        tx.commit()?;
        Ok(result)
    }
}
