//! On a break in coverage, commit the new database mark before publishing
//! the owner. Only a matching pair can continue an earlier lower bound.

use super::{
    Reservation,
    identity::{self, Pair},
    record::{Mark, Previous, Record},
};
use crate::{Result, SqliteStore, StoreError, process_lock::survey::Prior};
use ito_process_sys::ProcessIdentity;
use std::{
    fs::File,
    path::{Path, PathBuf},
};

pub(super) struct Stamp {
    database: PathBuf,
    pair: Pair,
    record: Record,
}

fn new_mark() -> Result<Mark> {
    let mut mark = [0; 16];
    getrandom::fill(&mut mark).map_err(|_| StoreError::Configuration)?;
    if mark == [0; 16] {
        return Err(StoreError::Configuration);
    }
    Ok(mark)
}

fn coverage(
    store: &SqliteStore,
    previous: Option<Previous>,
    binding: [u8; 32],
) -> Result<(Mark, u64, Prior)> {
    let (last, saved): (u64, Option<Mark>) = store.read(|db| {
        Ok(db.query_row(
            "SELECT (SELECT coalesce(max(execution_id),0) FROM executions),mark
             FROM process_lock WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    })?;
    let mut prior = Prior::default();
    if let (Some(previous), Some(mark)) = (previous, saved) {
        match previous {
            Previous::Qualified(old) => {
                if let Some(floor) = old.continued(mark, binding, last) {
                    return Ok((mark, floor, Prior::load(store, floor)?));
                }
            }
            Previous::Pending(old, holder) => {
                if let Some(floor) = old.continued(mark, binding, last) {
                    // Keep only the exact questions from this opening. The new
                    // persistent mark excludes all of them, even after a crash.
                    prior = Prior::pending(store, floor, holder, new_mark()?)?;
                }
            }
        }
    }
    let mark = new_mark()?;
    store.writer.transact(move |db| {
        if db.execute("UPDATE process_lock SET mark=?1 WHERE singleton=1", [mark])? != 1 {
            return Err(StoreError::Corrupt);
        }
        Ok(())
    })?;
    #[cfg(test)]
    super::tests::cut("mark");
    Ok((mark, last, prior))
}

impl Stamp {
    pub(super) fn qualified(&self) -> bool {
        self.record.marked()
    }

    pub(super) fn install(
        path: &Path,
        lock: &Reservation,
        store: &SqliteStore,
        previous: Option<Previous>,
        owner: ProcessIdentity,
    ) -> Result<(Self, Prior)> {
        let file = lock.descriptor()?;
        let directory = identity::directory(path)?;
        let pair = Pair::read(path, file)?;
        let (record, prior) = match pair.binding(&directory, store.history())? {
            Some(binding) => {
                let (mark, floor, prior) = coverage(store, previous, binding)?;
                (
                    Record::new(floor, mark, binding, owner, Record::disk(file)),
                    prior,
                )
            }
            None => {
                // Still record liveness. An unsupported volume never attests an exit.
                store.writer.transact(crate::process_lock::clear)?;
                (
                    Record::new(0, [0; 16], [0; 32], owner, None),
                    Prior::default(),
                )
            }
        };
        let stamp = Self {
            database: path.into(),
            pair,
            record,
        };
        // An error after publishing this PID must not leave a live-looking
        // reservation. Earlier failures leave the previous bytes alone.
        if let Err(error) = stamp.publish(lock, &directory) {
            file.set_len(0)?;
            file.sync_all()?;
            return Err(error);
        }
        Ok((stamp, prior))
    }

    fn publish(&self, lock: &Reservation, directory: &File) -> Result<()> {
        self.record.write(lock.descriptor()?)?;
        #[cfg(test)]
        super::tests::cut("sync");
        flush_directory(directory)?;
        #[cfg(test)]
        super::tests::cut("directory");
        self.check(lock)
    }

    pub(super) fn check(&self, lock: &Reservation) -> Result<()> {
        self.pair.check(&self.database, lock)?;
        if Record::read(lock.descriptor()?)?.as_ref() != Some(&self.record) {
            return Err(StoreError::Unauthorized);
        }
        Ok(())
    }

    pub(super) fn release(&self, lock: &Reservation) -> Result<()> {
        // Obtain flush rights before replacing the live owner. Never resolve
        // the drive letter again after publishing the release.
        #[cfg(windows)]
        let directory = identity::parent(lock)?.flush_handle()?;
        self.record.released().write(lock.descriptor()?)?;
        #[cfg(windows)]
        flush_directory(&directory)?;
        Ok(())
    }
}

fn flush_directory(directory: &File) -> Result<()> {
    #[cfg(test)]
    let directory = &super::tests::sync_target(directory, "directory")?;
    Ok(identity::flush_directory(directory)?)
}
