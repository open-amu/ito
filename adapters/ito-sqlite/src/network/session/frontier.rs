//! New capabilities wait for every live participant. Dropping a writer
//! removes its obligation, not the sequence used for its last decision.

use super::read;
use crate::{Result, StoreError, network::record};
use ito_domain::Binding;
use ito_ports::{
    network::{NetworkSequence, NetworkStatus},
    store::History,
};
use rusqlite::Connection;

fn sequence(raw: Option<u64>) -> Result<Option<NetworkSequence>> {
    raw.map(|value| NetworkSequence::new(value).ok_or(StoreError::Corrupt))
        .transpose()
}

pub(super) fn current(db: &Connection, history: History) -> Result<NetworkStatus> {
    let mut query = db.prepare_cached(
        "SELECT settled,published,last_issued FROM network_frontier WHERE store_epoch=?1",
    )?;
    let mut rows = query.query([history.epoch.get()])?;
    let row = rows.next()?.ok_or(StoreError::Corrupt)?;
    let settled = record::flag(row, "settled")?;
    let published = sequence(row.get("published")?)?;
    let last_issued = sequence(row.get("last_issued")?)?;
    if published > last_issued || rows.next()?.is_some() || (settled && published != last_issued) {
        return Err(StoreError::Corrupt);
    }
    Ok(NetworkStatus {
        latest: None,
        settled,
        peers_confirmed: settled,
        published,
        last_issued,
    })
}

pub(super) fn load(db: &Connection, history: History, binding: Binding) -> Result<NetworkStatus> {
    let mut status = current(db, history)?;
    status.latest = read::pair(db, history, binding)?.map(|pair| pair.latest);
    if !status.settled {
        status.peers_confirmed = !db
            .prepare_cached("SELECT 1 FROM network_waiting WHERE binding_id!=?1")?
            .exists([binding.id.get()])?;
    }
    Ok(status)
}
