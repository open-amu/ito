//! Keep vault insertion outside the writer. Only the latest reservation
//! may change the key used for new source envelopes.

mod record;
#[cfg(test)]
mod tests;

use record::Record;
pub(crate) use record::{initialize, restore, validate};

use crate::{Result, SqliteStore, StoreError, authority};
use ito_ports::{
    sources::KeyVersion,
    store::{History, StoreFailure},
};
use rusqlite::Connection;

/// Permission to insert a fresh vault slot for one particular history.
/// A reservation alone never activates the slot. Read [`SqliteStore::active_key`]
/// to resolve an uncertain publication.
///
/// ```
/// use ito_sqlite::KeyReservation;
/// fn inspect(key: KeyReservation) -> u64 { key.key_version().get() }
/// ```
/// ```compile_fail
/// use ito_sqlite::KeyReservation;
/// fn inspect(key: KeyReservation) -> u64 { key.key_version().get() }
/// fn change(key: &mut KeyReservation) { key.previous = None; }
/// ```
#[derive(Clone, Copy)]
pub struct KeyReservation {
    history: History,
    previous: Option<KeyVersion>,
    key_version: KeyVersion,
    can_provision: bool,
}

impl KeyReservation {
    /// Insert only at this version, without replacing an existing key.
    pub fn key_version(self) -> KeyVersion {
        self.key_version
    }

    /// Initial replay material is safe only in the original history,
    /// before publication and before any source commitment, even one since released.
    pub fn can_provision(self) -> bool {
        self.can_provision
    }
}

impl SqliteStore {
    /// Read the published source encryption version, ignoring pending insertions.
    pub fn active_key(&self) -> std::result::Result<Option<KeyVersion>, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, self.history())?;
            Ok(Record::read(db, self.history())?.active)
        })
        .map_err(Into::into)
    }

    /// Replace any pending insertion. Random positive SQLite integers keep
    /// separate restores independent. The vault must still reject collisions.
    pub fn reserve_key(&self) -> std::result::Result<KeyReservation, StoreFailure> {
        let raw = getrandom::u64().map_err(|_| StoreFailure::Unavailable)?;
        let key_version =
            KeyVersion::new(raw & i64::MAX as u64).ok_or(StoreFailure::Unavailable)?;
        let history = self.history();
        self.writer
            .transact(move |db| {
                authority::check_history(db, history)?;
                let old = Record::read(db, history)?;
                if old.active == Some(key_version) || old.pending == Some(key_version) {
                    return Err(StoreError::Configuration);
                }
                let can_provision = old.active.is_none() && empty_origin(db)?;
                old.replace(
                    db,
                    history,
                    Record {
                        active: old.active,
                        pending: Some(key_version),
                    },
                )?;
                Ok(KeyReservation {
                    history,
                    previous: old.active,
                    key_version,
                    can_provision,
                })
            })
            .map_err(Into::into)
    }

    /// Publish only after successful insert-only vault storage. A repeated
    /// publication of the active version leaves any newer reservation intact.
    pub fn publish_key(
        &self,
        reservation: KeyReservation,
    ) -> std::result::Result<(), StoreFailure> {
        let history = self.history();
        self.writer
            .transact(move |db| {
                authority::check_history(db, history)?;
                publish(db, reservation)
            })
            .map_err(Into::into)
    }
}

// A restore can predate the first use of a replay key on the displaced branch.
// Set headers and nonempty edit receipts survive ciphertext erasure.
fn empty_origin(db: &Connection) -> Result<bool> {
    let mut query = db.prepare_cached(
        "SELECT EXISTS (
             SELECT 1 FROM store_meta m JOIN store_epochs USING(store_epoch)
             WHERE m.singleton=1 AND reason IN ('created','upgraded')
               AND NOT EXISTS (SELECT 1 FROM store_epochs WHERE store_epoch<>m.store_epoch)),
           EXISTS (SELECT 1 FROM network_source_sets), EXISTS (SELECT 1 FROM network_sources),
           EXISTS (SELECT 1 FROM metadata_source_sets), EXISTS (SELECT 1 FROM metadata_sources),
           EXISTS (SELECT 1 FROM task_edits WHERE kind='trackers' AND operand!=zeroblob(34)),
           EXISTS (SELECT 1 FROM tracker_sources)",
    )?;
    let [
        original,
        initial,
        entries,
        supplement,
        metadata,
        edited,
        current,
    ]: [bool; 7] = query.query_row([], |r| {
        Ok([
            r.get(0)?,
            r.get(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?,
            r.get(6)?,
        ])
    })?;
    if initial != entries || supplement != metadata || (current && !edited) {
        return Err(StoreError::Corrupt);
    }
    Ok(original && !initial && !supplement && !edited)
}

fn publish(db: &Connection, reservation: KeyReservation) -> Result<()> {
    let history = reservation.history;
    authority::check_history(db, history)?;
    let old = Record::read(db, history)?;
    let next = Some(reservation.key_version);
    if old.active == next {
        return Ok(());
    }
    if old.active != reservation.previous
        || old.pending != next
        || old.active.is_none() && reservation.can_provision != empty_origin(db)?
    {
        return Err(StoreError::StalePlan);
    }
    old.replace(
        db,
        history,
        Record {
            active: next,
            pending: None,
        },
    )
}
