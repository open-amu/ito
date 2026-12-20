//! Exactly one connection mutates a profile. A job never escapes this module.

use std::{
    fs::{File, OpenOptions, TryLockError},
    path::Path,
    sync::{
        Mutex,
        mpsc::{self, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
};

use rusqlite::{Connection, Transaction, TransactionBehavior};

use crate::{Result, StoreError};

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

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
    pub(crate) fn start(mut db: Connection) -> Result<Self> {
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
        let (reply, wait) = mpsc::sync_channel(1);
        let job = Box::new(move |db: &mut Connection| {
            let result = transaction(db, operation, Transaction::commit);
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

// Keep the completion boundary injectable in tests. Only a committed value
// can reach a waiting caller. Dropping an unfinished transaction rolls it back.
pub(crate) fn transaction<'db, T>(
    db: &'db mut Connection,
    operation: impl FnOnce(&Connection) -> Result<T>,
    finish: impl FnOnce(Transaction<'db>) -> rusqlite::Result<()>,
) -> Result<T> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let value = operation(&tx)?;
    finish(tx).map_err(StoreError::Commit)?;
    Ok(value)
}

impl Drop for Writer {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
