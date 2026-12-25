//! Exactly one connection mutates a profile. A job never escapes this module.

mod connection;
mod generation;
mod profile;
mod queue;

use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::Instant,
};

use ito_ports::clock::Clock;
use rusqlite::{Connection, Transaction};

use crate::{Result, StoreError, watch};
use generation::Generation;
use queue::{Consumer, Queue};

type Job = Box<dyn FnOnce(&mut WriteConnection) + Send>;

pub(crate) use connection::{CommitCheck, WriteConnection};
pub(crate) use profile::{ProfileLock, lock};

/// The store owns one worker, one write connection and at most 64 waiting
/// jobs. A full queue returns [`StoreError::Busy`]. Accepted jobs cannot
/// be cancelled. Closing seals admission, drains the queue and joins the
/// worker before the store releases its profile lock. Drop is a fallback.
pub(crate) struct Writer {
    queue: Arc<Queue>,
    thread: Mutex<Option<JoinHandle<()>>>,
    clock: Arc<dyn Clock + Send + Sync>,
    watch: watch::Signal,
    needs_cleanup: Arc<AtomicBool>,
    generation: Arc<Generation>,
}

impl Writer {
    pub(crate) fn start(
        mut db: WriteConnection,
        watch: watch::Signal,
        clock: Arc<dyn Clock + Send + Sync>,
    ) -> Result<Self> {
        let queue = Arc::new(Queue::default());
        let worker = Arc::clone(&queue);
        let needs_cleanup = db.cleanup_signal();
        let generation = Arc::new(Generation::default());
        let active = Arc::clone(&generation);
        let thread = thread::Builder::new()
            .name("ito-sqlite".into())
            .spawn(move || {
                let _consumer = Consumer(&worker);
                while let Some(job) = worker.pop() {
                    active.run(|| job(&mut db));
                }
                drop(db);
            })?;
        Ok(Self {
            queue,
            thread: Mutex::new(Some(thread)),
            clock,
            watch,
            needs_cleanup,
            generation,
        })
    }

    pub(super) fn idle_generation(&self) -> Option<u64> {
        self.generation.idle()
    }

    pub(crate) fn check_open(&self) -> Result<()> {
        self.queue.check_open()
    }

    /// A reader looking for outstanding work may be the first caller after
    /// readback failed. Avoid waiting for an unrelated write to make progress.
    pub(crate) fn flush_deferred(&self) -> Result<()> {
        if self.needs_cleanup.load(Ordering::Acquire) {
            self.submit(true, |_| Ok(()))?;
        }
        Ok(())
    }

    pub(crate) fn transact<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        self.submit(false, operation)
    }

    pub(crate) fn submit<T, F>(&self, urgent: bool, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        self.submit_checked(urgent, operation, None)
    }

    pub(crate) fn submit_checked<T, F>(
        &self,
        urgent: bool,
        operation: F,
        check: Option<CommitCheck<T>>,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        let (reply, wait) = mpsc::sync_channel(1);
        let clock = Arc::clone(&self.clock);
        let signal = self.watch.clone();
        let job = Box::new(move |db: &mut WriteConnection| {
            let stamped = |db: &Connection| {
                let value = operation(db)?;
                watch::stamp(db, clock.now())?;
                Ok(value)
            };
            let result = match check {
                Some(check) => db.checked_transaction(stamped, |tx| tx.commit(), check),
                None => db.transaction(stamped, Transaction::commit),
            };
            if result.is_ok() {
                signal.notify();
            }
            let _ = reply.send(result);
        });
        self.queue.push(urgent, job)?;
        wait.recv().map_err(|_| StoreError::OutcomeUnknown)?
    }

    // The only job allowed after sealing runs on the original writer.
    // Waiting for either owner can time out without losing the worker.
    pub(super) fn finish(
        &self,
        deadline: Instant,
        quiesce: impl FnOnce() -> Result<bool>,
        finalize: impl FnOnce(&Connection) -> Result<()> + Send + 'static,
    ) -> Result<bool> {
        self.queue.seal()?;
        self.watch.notify();
        if !self.queue.drained(deadline)? || !quiesce()? || Instant::now() >= deadline {
            return Ok(false);
        }
        let (reply, wait) = mpsc::sync_channel(1);
        self.queue.finish(Box::new(move |writer| {
            let result = writer.transaction(
                |db| {
                    finalize(db)?;
                    if Instant::now() >= deadline {
                        return Err(StoreError::Busy);
                    }
                    Ok(true)
                },
                Transaction::commit,
            );
            let _ = reply.send(result);
        }))?;
        // A COMMIT already in progress must resolve before ownership can
        // change. A timeout must never race a later clean acknowledgement.
        let result = wait.recv().map_err(|_| StoreError::OutcomeUnknown)?;
        match result {
            Ok(true) => {
                self.close()?;
                Ok(true)
            }
            Err(StoreError::Busy) if Instant::now() >= deadline => Ok(false),
            other => other,
        }
    }

    pub(crate) fn close(&self) -> Result<()> {
        let mut thread = self.thread.lock().map_err(|_| StoreError::Closed)?;
        self.queue.close();
        self.watch.notify();
        if let Some(worker) = thread.take() {
            worker.join().map_err(|_| StoreError::OutcomeUnknown)?;
        }
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
