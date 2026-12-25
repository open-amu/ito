//! Transactional storage for one local Ito profile.
//!
//! Open a [`SqliteStore`] in the intended [`OpenMode`]. The host issues grants
//! and request windows. Inject the shared store through
//! [`ito_ports::acceptance::AcceptanceStore`]. Call [`SqliteStore::close`] to drain
//! the writer before replacing the file. No method invokes a download driver.
#![forbid(unsafe_code)]

mod authority;
mod checkpoint;
mod commit;
mod control;
mod delivery;
mod error;
mod files;
#[cfg(test)]
mod fixture;
mod network;
mod open;
mod playback;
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
pub use open::OpenMode;
pub use projection::InventoryTicket;
type Result<T> = std::result::Result<T, StoreError>;

/// The host shares one store per profile through `Arc`. Each store owns one
/// writer thread with 64 waiting jobs and one exclusive read-only connection
/// shared by reads and backups. Admitted calls run synchronously to completion.
/// Use [`Self::close`] to drain work and release the profile lock. Dropping
/// the final handle is a synchronous fallback. A plain close or Drop
/// leaves the profile dirty. Only [`ito_ports::shutdown::ShutdownStore`] can certify a clean exit.
pub struct SqliteStore {
    // Field order drains the writer before Drop releases the profile lock.
    writer: writer::Writer,
    reader: reader::Reader,
    clock: Arc<dyn Clock + Send + Sync>,
    watch: watch::Signal,
    spans: playback::Spans,
    decision: playback::Decision,
    previous_clean: bool,
    history: History,
}

impl SqliteStore {
    /// Open a profile on local storage. A second writer fails with [`StoreError::Busy`].
    /// Creation is explicit. Ordinary startup never initializes missing data.
    /// On Windows use a private local NTFS directory. Linked files or
    /// untrusted inheritance fail with [`StoreError::Configuration`].
    /// Inspect a failed reservation before retrying creation.
    pub fn open(
        path: &Path,
        mode: OpenMode,
        clock: impl Clock + Send + Sync + 'static,
    ) -> Result<Self> {
        let history = match mode {
            OpenMode::Create {
                profile,
                epoch: store_epoch,
            }
            | OpenMode::Existing {
                profile,
                epoch: store_epoch,
            }
            | OpenMode::Restore {
                profile,
                epoch: store_epoch,
                ..
            } => History {
                profile,
                epoch: store_epoch,
            },
        };
        #[cfg(not(windows))]
        let path = open::local_path(path)?;
        #[cfg(windows)]
        let (path, _pins) = open::profile_path(path, mode)?;
        let owner = writer::lock(&path)?;
        let mut db = writer::WriteConnection::new(open::writer(&path, mode)?)?;
        let clock: Arc<dyn Clock + Send + Sync> = Arc::new(clock);
        let previous_clean = db.transaction(
            |db| {
                let clean = shutdown::begin(db)?;
                recovery::restart(db)?;
                watch::stamp(db, clock.now())?;
                Ok(clean)
            },
            rusqlite::Transaction::commit,
        )?;
        let watch = watch::Signal::default();
        let reader = reader::Reader::new(open::reader(&path)?, owner);
        let writer = writer::Writer::start(db, watch.clone(), Arc::clone(&clock))?;
        Ok(Self {
            reader,
            writer,
            clock,
            watch,
            spans: playback::Spans::default(),
            decision: playback::Decision::default(),
            previous_clean,
            history,
        })
    }

    /// Publish a consistent, isolated backup. Only restore mode may activate it.
    /// Wait for the shared reader. A started backup cannot be cancelled.
    /// An ordinary error leaves the connection available for another backup.
    /// On Windows the destination directory must also be private. If its
    /// flush fails after publication, [`StoreError::OutcomeUnknown`] leaves
    /// the complete file in place. Inspect it before choosing a new name.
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
