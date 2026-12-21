//! A profile edit replaces exactly one policy. It never changes task facts,
//! opens the recovery barrier or authorizes a physical connection.

mod record;
mod session;
#[cfg(test)]
mod tests;

use crate::{Result, SqliteStore, StoreError, authority, recovery};
use ito_domain::NetworkPolicy;
use ito_ports::{
    network::{NetworkPlan, NetworkStore},
    store::{History, StoreEpoch, StoreFailure},
};
use rusqlite::Connection;

pub(crate) fn validate(db: &Connection) -> Result<()> {
    session::validate(db, &record::load(db)?)
}

pub(crate) fn reset_after_restore(
    db: &Connection,
    previous: StoreEpoch,
    active: StoreEpoch,
) -> Result<()> {
    record::replace(db, previous, active, &NetworkPolicy::initial())?;
    validate(db)
}

fn commit(db: &Connection, history: History, plan: &NetworkPlan) -> Result<()> {
    authority::check_history(db, plan.history())?;
    if !plan.matches(history, &record::load(db)?) {
        return Err(StoreError::StalePlan);
    }
    record::replace(db, history.epoch, history.epoch, plan.next())
}

impl NetworkStore for SqliteStore {
    fn network_policy(&self, history: History) -> std::result::Result<NetworkPolicy, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            record::load(db)
        })
        .map_err(Into::into)
    }

    fn commit_network(&self, plan: &NetworkPlan) -> std::result::Result<(), StoreFailure> {
        let history = self.history;
        let plan = plan.clone();
        // A withdrawal may overtake queued grants. Their full predecessors
        // are checked inside the transaction, after the queue chooses order.
        self.writer
            .submit(plan.withdraws_network(), move |db| {
                commit(db, history, &plan)
            })
            .map_err(Into::into)
    }

    fn network_ready(&self, history: History) -> std::result::Result<bool, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            recovery::can_dispatch(db)
        })
        .map_err(Into::into)
    }
}
