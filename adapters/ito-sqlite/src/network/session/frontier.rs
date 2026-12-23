//! New capabilities wait for every live participant. Dropping a writer
//! removes its obligation, not the sequence used for its last decision.

use super::read;
use crate::{Result, StoreError, network::record};
use ito_domain::Binding;
use ito_ports::{
    network::{NetworkSequence, NetworkStatus, OtherBindings},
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
        other_bindings: if settled {
            OtherBindings::Confirmed
        } else {
            OtherBindings::Waiting
        },
        published,
        last_issued,
    })
}

pub(super) fn load(db: &Connection, history: History, binding: Binding) -> Result<NetworkStatus> {
    let mut status = current(db, history)?;
    status.latest = read::pair(db, history, binding)?.map(|pair| pair.latest);
    if !status.settled {
        // No rows means every *other* binding is confirmed. A missing
        // assignment contributes zero, and explicit loss wins over any
        // number of newly joined or changing participants.
        let lost: Option<bool> = db
            .prepare_cached(
                "SELECT max(n.phase IS 'unverified') FROM network_waiting w
                 LEFT JOIN network_sessions n ON n.binding_id=w.binding_id
                   AND n.store_epoch=w.store_epoch AND n.slot='latest'
                 WHERE w.binding_id!=?1",
            )?
            .query_row([binding.id.get()], |row| row.get(0))?;
        status.other_bindings = match lost {
            None => OtherBindings::Confirmed,
            Some(false) => OtherBindings::Waiting,
            Some(true) => OtherBindings::Unverified,
        };
    }
    Ok(status)
}
