//! A COMMIT error can be retried only when rollback was independently observed.

use crate::{Result, StoreError};
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// The writer thread owns the sole write connection and its rollback observer.
/// Admitted writes run to completion before the worker drops both on shutdown.
pub(crate) struct WriteConnection {
    db: Connection,
    rolled_back: Arc<AtomicBool>,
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
