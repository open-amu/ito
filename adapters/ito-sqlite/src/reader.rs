//! Move each read-only connection to one caller at a time.
//! Never hold the handoff mutex during SQLite work, file publication or teardown.

use std::{
    mem,
    sync::{Arc, Condvar, Mutex, PoisonError},
    time::Instant,
};

use rusqlite::Connection;

use crate::{Result, StoreError, writer::ProfileLock};

// Reuse only the compiled statement, and only on the read-only connection.
// A writer can change its authorizer's decision after a WAL commit. SQLite
// checks that decision at prepare time, so each writer readback must prepare
// these history and recovery guards again.
pub(super) fn guard_row<T>(
    db: &Connection,
    sql: &str,
    read: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    if db.is_readonly(rusqlite::MAIN_DB)? {
        return db.prepare_cached(sql)?.query_row([], read);
    }
    db.query_row(sql, [], read)
}

/// Each reader serializes its own callers. Closing cancels waiters and
/// drains the active operation before releasing ownership.
pub(super) struct Reader {
    slot: Mutex<Slot>,
    changed: Condvar,
}

enum Slot {
    Ready(Box<Profile>),
    Quiescent(Box<Profile>),
    Poisoned(Box<Profile>),
    InUse,
    Closing,
    Closed,
}

/// Field order closes both connections before the last reader unlocks
/// the profile, including during implicit shutdown.
struct Profile {
    db: Connection,
    _owner: Arc<ProfileLock>,
}

/// One synchronous operation owns this connection until return or unwind.
/// Dropping the checkout returns the reader or finishes an outstanding close.
struct Checkout<'a> {
    reader: &'a Reader,
    profile: Option<Box<Profile>>,
}

impl Reader {
    pub(super) fn new(db: Connection, owner: Arc<ProfileLock>) -> Self {
        Self {
            slot: Mutex::new(Slot::Ready(Box::new(Profile { db, _owner: owner }))),
            changed: Condvar::new(),
        }
    }

    // A failed ordinary reader still rules out backup. Never wait for a read.
    pub(super) fn check_usable(&self) -> Result<()> {
        let slot = self.slot.lock().map_err(|_| StoreError::Closed)?;
        match *slot {
            Slot::Ready(_) | Slot::InUse => Ok(()),
            _ => Err(StoreError::Closed),
        }
    }

    pub(super) fn with<T>(
        &self,
        operation: impl FnOnce(&mut Connection) -> Result<T>,
    ) -> Result<T> {
        let mut checkout = self.checkout()?;
        let profile = checkout.profile.as_mut().ok_or(StoreError::Closed)?;
        operation(&mut profile.db)
    }

    fn checkout(&self) -> Result<Checkout<'_>> {
        let slot = self.slot.lock().map_err(|_| StoreError::Closed)?;
        let mut slot = self
            .changed
            .wait_while(slot, |s| matches!(s, Slot::InUse))
            .map_err(|_| StoreError::Closed)?;
        match mem::replace(&mut *slot, Slot::InUse) {
            Slot::Ready(profile) => Ok(Checkout {
                reader: self,
                profile: Some(profile),
            }),
            blocked @ (Slot::Closing
            | Slot::Closed
            | Slot::Quiescent(_)
            | Slot::Poisoned(_)
            | Slot::InUse) => {
                *slot = blocked;
                Err(StoreError::Closed)
            }
        }
    }

    // Keep the profile lock until after the final writer commit. A waiter
    // that passed the earlier writer check must not start a new checkout.
    pub(super) fn quiesce(&self, deadline: Instant) -> Result<bool> {
        let slot = self.slot.lock().map_err(|_| StoreError::Closed)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let (mut slot, _) = self
            .changed
            .wait_timeout_while(slot, remaining, |current| matches!(current, Slot::InUse))
            .map_err(|_| StoreError::Closed)?;
        match mem::replace(&mut *slot, Slot::Closed) {
            Slot::Ready(profile) | Slot::Quiescent(profile) => {
                *slot = Slot::Quiescent(profile);
                self.changed.notify_all();
                Ok(true)
            }
            Slot::InUse => {
                *slot = Slot::InUse;
                Ok(false)
            }
            unavailable @ (Slot::Closing | Slot::Closed | Slot::Poisoned(_)) => {
                *slot = unavailable;
                Err(StoreError::Closed)
            }
        }
    }

    pub(super) fn close(&self) -> Result<()> {
        let mut slot = self.slot.lock().map_err(|_| StoreError::Closed)?;
        match mem::replace(&mut *slot, Slot::Closing) {
            Slot::Ready(profile) | Slot::Quiescent(profile) => {
                drop(slot);
                self.retire(profile);
            }
            Slot::Poisoned(profile) => {
                drop(slot);
                self.retire(profile);
                return Err(StoreError::Closed);
            }
            Slot::InUse | Slot::Closing => {
                self.changed.notify_all();
                let _closed = self
                    .changed
                    .wait_while(slot, |s| matches!(s, Slot::Closing))
                    .map_err(|_| StoreError::Closed)?;
            }
            Slot::Closed => *slot = Slot::Closed,
        }
        Ok(())
    }

    // Every concurrent close must wait for this connection to be gone.
    fn retire(&self, profile: Box<Profile>) {
        drop(profile);
        *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = Slot::Closed;
        self.changed.notify_all();
    }
}

impl Drop for Checkout<'_> {
    fn drop(&mut self) {
        let Some(profile) = self.profile.take() else {
            return;
        };
        let mut slot = self
            .reader
            .slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        match &*slot {
            Slot::InUse if std::thread::panicking() => {
                // An interrupted operation may leave the connection unsafe to reuse.
                *slot = Slot::Poisoned(profile);
                self.reader.changed.notify_all();
            }
            Slot::InUse => {
                *slot = Slot::Ready(profile);
                self.reader.changed.notify_all();
            }
            Slot::Closing => {
                drop(slot);
                self.reader.retire(profile);
            }
            // Only an in-use or draining slot may receive a connection.
            // Never replace another owner's connection or reopen a closed slot.
            Slot::Ready(_) | Slot::Quiescent(_) | Slot::Poisoned(_) | Slot::Closed => {}
        }
    }
}

#[cfg(test)]
mod tests;
