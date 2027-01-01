//! Capture the final sequence issued before the desktop connection rules
//! changed. Each issuance belongs to exactly one side, even after restore.

use crate::{Result, StoreError};
use ito_domain::{NetworkLimits, TaskLimits};
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};

// An old closed preparation and a current one can have identical physical
// fields. Bind the frontier to this profile so losing a sequence is detected
// even when no surviving activation can prove which budget was in force.
fn digest(profile: u64, epoch: u64, sequence: u64) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"ito-network-cutover-v1")
        .chain_update(profile.to_be_bytes())
        .chain_update(epoch.to_be_bytes())
        .chain_update(sequence.to_be_bytes())
        .finalize()
        .into()
}

pub(crate) fn initialize(db: &Connection) -> Result<()> {
    let (profile, epoch, sequence) = db.query_row(
        "SELECT m.profile_id,f.store_epoch,coalesce(f.last_issued,0)
         FROM network_frontier f JOIN store_meta m USING(store_epoch)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let changed = db.execute(
        "INSERT INTO network_cutover VALUES (1,?1,?2,?3,?4,?5,?6)",
        params![
            epoch,
            sequence,
            TaskLimits::DEFAULT_CONNECTIONS,
            NetworkLimits::MAX_SESSION_CONNECTIONS,
            NetworkLimits::MAX_SESSION_RATE,
            digest(profile, epoch, sequence).as_slice(),
        ],
    )?;
    if changed != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) struct Cutover(u64, u64);

impl Cutover {
    pub(super) fn load(db: &Connection) -> Result<Self> {
        // During preflight the old format has no cut. All its rows use
        // the historical interpretation, including closed preparations.
        if !db.table_exists(Some("main"), "network_cutover")? {
            if db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))? >= 17 {
                return Err(StoreError::Corrupt);
            }
            return Ok(Self(u64::MAX, u64::MAX));
        }
        let mut query = db.prepare_cached(
            "SELECT c.store_epoch,c.last_sequence,m.profile_id,c.digest
               FROM network_cutover c JOIN store_meta m USING(singleton)
               JOIN network_frontier f ON f.store_epoch=m.store_epoch
              WHERE c.singleton=1 AND c.default_connections=?1 AND c.max_connections=?2
                AND c.max_rate=?3 AND c.last_sequence>=0 AND c.store_epoch>0
                AND (c.store_epoch,c.last_sequence)<=(f.store_epoch,coalesce(f.last_issued,0))",
        )?;
        let mut rows = query.query(params![
            TaskLimits::DEFAULT_CONNECTIONS,
            NetworkLimits::MAX_SESSION_CONNECTIONS,
            NetworkLimits::MAX_SESSION_RATE
        ])?;
        let row = rows.next()?.ok_or(StoreError::Corrupt)?;
        let cutover = Self(row.get(0)?, row.get(1)?);
        let expected = digest(row.get(2)?, cutover.0, cutover.1);
        if !matches!(row.get_ref(3)?, rusqlite::types::ValueRef::Blob(bytes) if bytes == expected) {
            return Err(StoreError::Corrupt);
        }
        Ok(cutover)
    }

    pub(super) fn prior(self, epoch: u64, sequence: u64) -> bool {
        (epoch, sequence) <= (self.0, self.1)
    }
}
