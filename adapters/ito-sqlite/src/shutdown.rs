//! Invalidate the previous clean marker before recovery. Only a drained
//! profile with the original owner may seal a new final watermark.

mod proofs;
use ito_domain::Binding;
use ito_ports::{
    files::FileIdentity,
    shutdown::{ShutdownProof, ShutdownStore},
    store::{History, StoreFailure},
};
use rusqlite::{Connection, OptionalExtension};
use std::time::{Duration, Instant};

use crate::{Result, SqliteStore, StoreError, authority};

pub(crate) fn clean_at_watermark(db: &Connection) -> Result<bool> {
    let (clean, last, current): (u64, u64, u64) = db
        .query_row(
            "SELECT s.clean, s.high_water, e.high_water FROM shutdown_marker s
         JOIN event_cursor e USING(singleton) WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .ok_or(StoreError::Corrupt)?;
    if clean > 1 || last > current || (clean == 1 && last != current) {
        return Err(StoreError::Corrupt);
    }
    Ok(clean == 1)
}

pub(super) fn begin(db: &Connection) -> Result<bool> {
    let previous = clean_at_watermark(db)?;
    if db.execute("UPDATE shutdown_marker SET clean=0 WHERE singleton=1", [])? != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(previous)
}

fn certify(db: &Connection, history: History) -> Result<()> {
    authority::check_history(db, history)?;
    // A previous COMMIT may have succeeded without an acknowledgement.
    // Only the same sealed history at the same final cursor proves success.
    if clean_at_watermark(db)? {
        return Ok(());
    }
    let changed = db.execute(
        "UPDATE shutdown_marker SET clean=1,
         high_water=(SELECT high_water FROM event_cursor WHERE singleton=1)
         WHERE singleton=1 AND clean=0",
        [],
    )?;
    if changed != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

impl SqliteStore {
    // Validate the open history without waiting for either reader.
    fn check_owner(&self, history: History) -> Result<()> {
        if history.profile != self.history.profile {
            return Err(StoreError::WrongProfile);
        }
        if history.epoch != self.history.epoch {
            return Err(StoreError::WrongEpoch);
        }
        Ok(())
    }

    /// Whether the prior host certified shutdown at this profile's watermark.
    /// New databases and older schemas have no proof. Always reconcile
    /// outstanding work regardless of this diagnostic.
    pub fn previously_clean(&self) -> bool {
        self.previous_clean
    }
}

impl ShutdownStore for SqliteStore {
    fn check_history(&self, history: History) -> std::result::Result<(), StoreFailure> {
        self.check_owner(history)?;
        self.writer.check_open().map_err(Into::into)
    }

    fn check_writers(
        &self,
        history: History,
        groups: &[(Binding, FileIdentity)],
    ) -> std::result::Result<(), StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            proofs::check_writers(db, groups)
        })
        .map_err(Into::into)
    }

    fn finish_managed(
        &self,
        history: History,
        proofs: &[ShutdownProof<'_>],
        remaining: Duration,
    ) -> std::result::Result<bool, StoreFailure> {
        self.check_owner(history)?;
        let deadline = Instant::now()
            .checked_add(remaining)
            .ok_or(StoreFailure::OutOfRange)?;
        let evidence = proofs::collect(history, proofs)?;
        let clean = self.writer.finish(
            deadline,
            || {
                let backup = self.backup_reader.quiesce(deadline)?;
                let ordinary = self.reader.quiesce(deadline)?;
                Ok(backup && ordinary)
            },
            move |db| {
                proofs::verify(db, history, &evidence)?;
                if !evidence.is_empty() {
                    crate::process_lock::clear(db)?;
                }
                certify(db, history)
            },
        )?;
        if clean {
            self.close_readers()?;
            if let Some(process) = &self.process {
                // The final transaction counted every active managed binding
                // and ruled out unanswered creates that could hide a writer.
                process.certified();
            }
        }
        Ok(clean)
    }
}

#[cfg(test)]
mod tests;
