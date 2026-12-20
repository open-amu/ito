//! Exactly one connection mutates a profile. A job never escapes this module.

use std::{
    fs::{File, OpenOptions, TryLockError},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
};

use rusqlite::{Connection, Transaction, TransactionBehavior};

use crate::{Result, StoreError};

type Job = Box<dyn FnOnce(&mut WriteConnection) + Send>;

/// The writer thread owns the sole write connection and its rollback observer.
/// Admitted writes run to completion before the worker drops both on shutdown.
pub(crate) struct WriteConnection {
    db: Connection,
    rolled_back: Arc<AtomicBool>,
}

/// The store owns one worker, one write connection and at most 64 waiting
/// jobs. A full queue returns [`StoreError::Busy`]. Accepted jobs cannot
/// be cancelled. Closing drops the sender, drains the queue and joins the
/// worker before the store releases its profile lock. Drop is a fallback.
pub(crate) struct Writer {
    sender: Mutex<Option<SyncSender<Job>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

/// The sidecar must remain in place after unlock. Unlinking it would allow
/// another process to take a lock on a different inode during handoff.
pub(crate) fn lock(path: &Path) -> Result<File> {
    let mut name = path.as_os_str().to_owned();
    name.push(".ito-lock");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(name)?;
    file.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => StoreError::Busy,
        TryLockError::Error(error) => StoreError::Io(error),
    })?;
    Ok(file)
}

impl Writer {
    pub(crate) fn start(mut db: WriteConnection) -> Result<Self> {
        // Every admitted job owns a fixed-size command or a checked plan.
        // Large immutable writer sets are shared with the original snapshot.
        let (sender, queue) = mpsc::sync_channel::<Job>(64);
        let thread = thread::Builder::new()
            .name("ito-sqlite".into())
            .spawn(move || {
                for job in queue {
                    job(&mut db);
                }
                drop(db);
            })?;
        Ok(Self {
            sender: Mutex::new(Some(sender)),
            thread: Mutex::new(Some(thread)),
        })
    }

    pub(crate) fn check_open(&self) -> Result<()> {
        if self
            .sender
            .lock()
            .map_err(|_| StoreError::Closed)?
            .is_none()
        {
            return Err(StoreError::Closed);
        }
        Ok(())
    }

    pub(crate) fn transact<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        // One reply per job. The worker releases the sender on completion.
        // Abandoning the wait cannot cancel an admitted transaction.
        let (reply, wait) = mpsc::sync_channel(1);
        let job = Box::new(move |db: &mut WriteConnection| {
            let result = db.transaction(operation, Transaction::commit);
            // The caller may already have gone away. Receipt lookup resolves a lost response.
            let _ = reply.send(result);
        });
        self.sender
            .lock()
            .map_err(|_| StoreError::Closed)?
            .as_ref()
            .ok_or(StoreError::Closed)?
            .try_send(job)
            .map_err(|error| match error {
                TrySendError::Full(_) => StoreError::Busy,
                TrySendError::Disconnected(_) => StoreError::Closed,
            })?;
        wait.recv().map_err(|_| StoreError::OutcomeUnknown)?
    }

    pub(crate) fn close(&self) -> Result<()> {
        let mut thread = self.thread.lock().map_err(|_| StoreError::Closed)?;
        self.sender.lock().map_err(|_| StoreError::Closed)?.take();
        if let Some(worker) = thread.take() {
            worker.join().map_err(|_| StoreError::OutcomeUnknown)?;
        }
        Ok(())
    }
}

impl WriteConnection {
    pub(crate) fn new(mut db: Connection) -> Result<Self> {
        let rolled_back = Arc::new(AtomicBool::new(false));
        let observer = Arc::clone(&rolled_back);
        // SQLite invokes the hook synchronously on the connection's owner thread.
        db.rollback_hook(Some(move || observer.store(true, Ordering::Relaxed)))?;
        Ok(Self { db, rolled_back })
    }

    // Keep completion injectable for lost-result tests. Both COMMIT and ROLLBACK
    // restore autocommit, so that flag alone cannot identify a failed write.
    pub(crate) fn transaction<'db, T>(
        &'db mut self,
        operation: impl FnOnce(&Connection) -> Result<T>,
        finish: impl FnOnce(Transaction<'db>) -> rusqlite::Result<()>,
    ) -> Result<T> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.rolled_back.store(false, Ordering::Relaxed);
        let value = operation(&tx)?;
        finish(tx).map_err(|error| {
            StoreError::at_commit(error, self.rolled_back.load(Ordering::Relaxed))
        })?;
        Ok(value)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
