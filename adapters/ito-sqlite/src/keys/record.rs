//! Bind both optional versions to the profile and epoch. Losing the active
//! value must never be mistaken for an uninitialized vault.

use crate::{Result, StoreError, authority, columns};
use ito_ports::{
    sources::KeyVersion,
    store::{History, StoreEpoch},
};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Record {
    pub(super) active: Option<KeyVersion>,
    pub(super) pending: Option<KeyVersion>,
}

impl Record {
    fn digest(self, history: History) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(b"ito/source-keys/1");
        hash.update(history.profile.get().to_be_bytes());
        hash.update(history.epoch.get().to_be_bytes());
        hash.update(self.active.map_or(0, KeyVersion::get).to_be_bytes());
        hash.update(self.pending.map_or(0, KeyVersion::get).to_be_bytes());
        hash.finalize().into()
    }

    pub(super) fn read(db: &Connection, history: History) -> Result<Self> {
        let mut stmt = db.prepare_cached(
            "SELECT singleton,store_epoch,active_version,pending_version,digest FROM source_keys",
        )?;
        let mut rows = stmt.query([])?;
        let row = rows.next()?.ok_or(StoreError::Corrupt)?;
        let key_version = |index: usize| -> Result<_> {
            row.get::<_, Option<u64>>(index)?
                .map(|n| KeyVersion::new(n).ok_or(StoreError::Corrupt))
                .transpose()
        };
        let current = Self {
            active: key_version(2)?,
            pending: key_version(3)?,
        };
        if row.get::<_, u64>(0)? != 1
            || row.get::<_, u64>(1)? != history.epoch.get()
            || current.pending.is_some() && current.active == current.pending
            || current.digest(history) != columns::fixed(row, "digest")?
            || rows.next()?.is_some()
        {
            return Err(StoreError::Corrupt);
        }
        Ok(current)
    }

    pub(super) fn replace(self, db: &Connection, history: History, next: Self) -> Result<()> {
        let changed = db.execute(
            "UPDATE source_keys SET store_epoch=?1,active_version=?2,pending_version=?3,digest=?4
             WHERE singleton=1 AND active_version IS ?5 AND pending_version IS ?6",
            params![
                history.epoch.get(),
                next.active.map(KeyVersion::get),
                next.pending.map(KeyVersion::get),
                next.digest(history),
                self.active.map(KeyVersion::get),
                self.pending.map(KeyVersion::get)
            ],
        )?;
        if changed != 1 || Self::read(db, history)? != next {
            return Err(StoreError::Corrupt);
        }
        Ok(())
    }
}

pub(crate) fn initialize(db: &Connection) -> Result<()> {
    let (profile, epoch) = authority::identity(db)?;
    let digest = Record {
        active: None,
        pending: None,
    }
    .digest(History { profile, epoch });
    if db.execute(
        "INSERT INTO source_keys(singleton,store_epoch,digest) VALUES (1,?1,?2)",
        params![epoch.get(), digest],
    )? != 1
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(crate) fn validate(db: &Connection) -> Result<()> {
    let (profile, epoch) = authority::identity(db)?;
    Record::read(db, History { profile, epoch })?;
    Ok(())
}

pub(crate) fn restore(db: &Connection, previous: StoreEpoch) -> Result<()> {
    let (profile, epoch) = authority::identity(db)?;
    let old = Record::read(
        db,
        History {
            profile,
            epoch: previous,
        },
    )?;
    old.replace(
        db,
        History { profile, epoch },
        Record {
            active: old.active,
            pending: None,
        },
    )
}
