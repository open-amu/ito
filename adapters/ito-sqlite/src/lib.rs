//! Transactional storage for one local Ito profile.
//!
//! Create a [`SqliteStore`] once, then reopen its stored identity. The host issues grants
//! and request windows. Inject the shared store through
//! [`ito_ports::acceptance::AcceptanceStore`]. Call [`SqliteStore::close`] to drain
//! the writer before replacing the file. No method invokes a download driver.
//!
//! On Android and iOS, supply absolute paths in dedicated app-private
//! directories. Keep those paths stable and exclusive to this app while
//! in use. Opening, creating, backing up and restoring check the parent
//! and existing files for ownership, links and untrusted write access.
//! Shared storage and App Groups are outside this contract.
#![forbid(unsafe_code)]

mod authority;
mod checkpoint;
mod columns;
mod commit;
mod control;
mod deletion;
mod delivery;
mod error;
mod export;
mod files;
#[cfg(test)]
mod fixture;
mod keys;
mod member_pages;
mod network;
mod open;
mod playback;
mod process_lock;
mod projection;
mod quota;
mod reader;
mod recovery;
mod selection;
mod shutdown;
mod sources;
mod watch;
mod writer;

use ito_ports::{clock::Clock, store::History};
use rusqlite::Connection;
use std::{path::Path, sync::Arc};

pub use error::StoreError;
pub use keys::KeyReservation;
pub use open::{OpenMode, ProfileIdentity, RestoreInventory};
pub use process_lock::{ExitReview, HolderStart, ProcessLock, Registration};
pub use projection::InventoryTicket;
pub use sources::metainfo::TaskDetails;
type Result<T> = std::result::Result<T, StoreError>;

/// The host shares one store per profile through `Arc`. Each store owns one
/// writer thread with 64 waiting jobs and two read-only connections, one
/// reserved for backup. Neither holds a transaction while idle.
/// Admitted calls run synchronously to completion.
/// Use [`Self::close`] to drain work and release the profile lock. Dropping
/// the final handle is a synchronous fallback. A plain close or Drop
/// leaves the profile dirty. Only [`ito_ports::shutdown::ShutdownStore`] can certify a clean exit.
pub struct SqliteStore {
    // Drop drains the writer, then closes backup before the ordinary reader.
    writer: writer::Writer,
    backup_reader: reader::Reader,
    reader: reader::Reader,
    clock: Arc<dyn Clock + Send + Sync>,
    watch: watch::Signal,
    spans: playback::Spans,
    decision: playback::Decision,
    previous_clean: bool,
    process: Option<process_lock::Authority>,
    history: History,
}

impl SqliteStore {
    /// Stored identity of this handle. Closing does not change the value.
    /// After restore obtain the new history from the replacement handle.
    pub fn history(&self) -> History {
        self.history
    }

    fn launch(
        path: &Path,
        db: Connection,
        owner: writer::ProfileLock,
        history: History,
        keep_coverage: bool,
        clock: impl Clock + Send + Sync + 'static,
    ) -> Result<Self> {
        let owner = Arc::new(owner);
        let mut db = writer::WriteConnection::new(db)?;
        let clock: Arc<dyn Clock + Send + Sync> = Arc::new(clock);
        let previous_clean = db.transaction(
            |db| {
                let clean = shutdown::begin(db)?;
                if !keep_coverage {
                    process_lock::clear(db)?;
                }
                recovery::restart(db)?;
                watch::stamp(db, clock.now())?;
                Ok(clean)
            },
            rusqlite::Transaction::commit,
        )?;
        let watch = watch::Signal::default();
        let reader = reader::Reader::new(open::reader(path)?, Arc::clone(&owner));
        let backup_reader = reader::Reader::new(open::reader(path)?, Arc::clone(&owner));
        let writer = writer::Writer::start(db, watch.clone(), Arc::clone(&clock))?;
        Ok(Self {
            writer,
            backup_reader,
            reader,
            clock,
            watch,
            spans: playback::Spans::default(),
            decision: playback::Decision::default(),
            previous_clean,
            process: None,
            history,
        })
    }

    /// Publish a consistent, isolated backup. Only restore mode may activate it.
    /// Backups take turns on a dedicated connection opened with the store.
    /// Ordinary reads continue. A running backup cannot be cancelled.
    /// [`Self::close`] waits for it to finish.
    /// An ordinary error leaves the connection available for another backup.
    /// On Windows, Android and iOS the destination must also be private. If its
    /// flush fails after publication, [`StoreError::OutcomeUnknown`] leaves
    /// the complete file in place. Inspect it before choosing a new name.
    pub fn backup(&self, destination: &Path) -> Result<()> {
        self.writer.check_open()?;
        self.backup_reader.with(|db| {
            self.reader.check_usable()?;
            open::backup(db, destination)
        })
    }

    /// Stop admissions, drain admitted writes and wait for both backup and
    /// ordinary reads. Repeated closes are safe. A reader interrupted by a panic
    /// cannot be reused and reports [`StoreError::Closed`] during shutdown.
    pub fn close(&self) -> Result<()> {
        let result = self.writer.close();
        self.close_readers()?;
        if let Some(process) = &self.process {
            process.closed();
        }
        result
    }

    fn close_readers(&self) -> Result<()> {
        let backup = self.backup_reader.close();
        let ordinary = self.reader.close();
        backup.and(ordinary)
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
