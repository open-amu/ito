//! Resolve lost COMMIT acknowledgements before another writer can reuse
//! a rolled-back key. A witnessed rollback never grants a send right.

use crate::{Result, StoreError};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Only for keys freshly inserted by this transaction. A lost acknowledgement
/// can be resolved here while the caller is still waiting for its key. If
/// readback also fails, the caller must never subsequently receive that key.
pub(crate) struct CommitCheck<T> {
    pub(crate) confirm: fn(&Connection, &T) -> Result<bool>,
    pub(crate) abandon: fn(&Connection, &T) -> Result<()>,
}

type Deferred = Box<dyn Fn(&Connection) -> Result<()> + Send>;

/// The writer thread owns the sole write connection and its rollback observer.
/// At most one unpublished key awaits cleanup. Until it is resolved, later
/// transactions cannot run. On process exit normal startup handles the row.
pub(crate) struct WriteConnection {
    db: Connection,
    rolled_back: Arc<AtomicBool>,
    deferred: Option<Deferred>,
    needs_cleanup: Arc<AtomicBool>,
}

impl WriteConnection {
    pub(crate) fn new(mut db: Connection) -> Result<Self> {
        let rolled_back = Arc::new(AtomicBool::new(false));
        let observer = Arc::clone(&rolled_back);
        // SQLite invokes the hook synchronously on the connection's owner thread.
        db.rollback_hook(Some(move || observer.store(true, Ordering::Relaxed)))?;
        Ok(Self {
            db,
            rolled_back,
            deferred: None,
            needs_cleanup: Arc::new(AtomicBool::new(false)),
        })
    }

    pub(super) fn cleanup_signal(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.needs_cleanup)
    }

    fn cleanup(&mut self) -> Result<()> {
        let Some(abandon) = self.deferred.as_ref() else {
            return Ok(());
        };
        // Commit cleanup separately. Otherwise a new grant might reuse the
        // same key in a transaction whose acknowledgement could also be lost.
        if !self.db.is_autocommit() {
            self.db.execute_batch("ROLLBACK")?;
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        abandon(&tx)?;
        // The waiting job has not started. A failure here retains the
        // idempotent cleanup, never an ambiguous outcome for that job.
        tx.commit()?;
        self.deferred = None;
        self.needs_cleanup.store(false, Ordering::Release);
        Ok(())
    }

    // Keep completion injectable for lost-result tests. Both COMMIT and ROLLBACK
    // restore autocommit, so that flag alone cannot identify a failed write.
    pub(crate) fn transaction<'db, T>(
        &'db mut self,
        operation: impl FnOnce(&Connection) -> Result<T>,
        finish: impl FnOnce(Transaction<'db>) -> rusqlite::Result<()>,
    ) -> Result<T> {
        let (value, completion) = self.execute(operation, finish)?;
        completion.map(|()| value)
    }

    pub(crate) fn checked_transaction<T: Send + 'static>(
        &mut self,
        operation: impl FnOnce(&Connection) -> Result<T>,
        finish: impl FnOnce(Transaction<'_>) -> rusqlite::Result<()>,
        check: CommitCheck<T>,
    ) -> Result<T> {
        let (value, completion) = self.execute(operation, finish)?;
        let Err(error) = completion else {
            return Ok(value);
        };
        if self.rolled_back.load(Ordering::Relaxed) {
            return Err(error);
        }
        // Never use a read of our own uncommitted insert as a durable proof.
        if self.db.is_autocommit()
            && let Ok(confirmed) = (check.confirm)(&self.db, &value)
        {
            return if confirmed { Ok(value) } else { Err(error) };
        }
        self.deferred = Some(Box::new(move |db| (check.abandon)(db, &value)));
        self.needs_cleanup.store(true, Ordering::Release);
        Err(error)
    }

    fn execute<'db, T>(
        &'db mut self,
        operation: impl FnOnce(&Connection) -> Result<T>,
        finish: impl FnOnce(Transaction<'db>) -> rusqlite::Result<()>,
    ) -> Result<(T, Result<()>)> {
        self.cleanup()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.rolled_back.store(false, Ordering::Relaxed);
        let value = operation(&tx)?;
        let completion = finish(tx).map_err(|error| {
            StoreError::at_commit(error, self.rolled_back.load(Ordering::Relaxed))
        });
        Ok((value, completion))
    }
}
