//! Issue one binding-scoped absolute assignment or confirm its readback.
//! No storage operation communicates with the driver or grants a retry.

mod budget;
mod codec;
mod frontier;
mod read;
mod stage;
#[cfg(test)]
mod tests;
mod write;

use super::record;
use crate::{Result, SqliteStore, StoreError, authority, delivery};
use ito_domain::{Binding, NetworkPolicy, NetworkSettings};
use ito_ports::{
    network::{
        NetworkAction, NetworkPhase, NetworkSessionSnapshot, NetworkSessionStore, NetworkStatus,
        SessionPlan,
    },
    store::{History, StoreFailure},
};
use rusqlite::{Connection, params};

pub(super) fn validate(db: &Connection, policy: &NetworkPolicy) -> Result<()> {
    let (profile, epoch) = authority::identity(db)?;
    let history = History { profile, epoch };
    let status = frontier::current(db, history)?;
    read::validate(db, history, policy, status.published)?;
    budget::validate(db)
}

fn snapshot(db: &Connection, history: History, binding: Binding) -> Result<NetworkSessionSnapshot> {
    let attempt = binding.attempt;
    let facts =
        delivery::snapshot(db, history, attempt.execution.task)?.ok_or(StoreError::StalePlan)?;
    if facts.task.execution() != attempt.execution
        || !facts.task.writers().contains(binding)
        || !db
            .prepare_cached(
                "SELECT 1 FROM bindings WHERE binding_id=?1 AND execution_id=?2
             AND attempt=?3 AND active=1",
            )?
            .exists(params![
                binding.id.get(),
                attempt.execution.id.get(),
                attempt.number.get()
            ])?
    {
        return Err(StoreError::StalePlan);
    }
    Ok(NetworkSessionSnapshot {
        policy: record::load(db)?,
        facts,
        status: frontier::load(db, history, binding)?,
    })
}

fn commit(db: &Connection, history: History, plan: &SessionPlan) -> Result<()> {
    let next = plan.next();
    let action = &next.action;
    let binding = action.binding;
    let NetworkSessionSnapshot {
        policy,
        facts,
        status,
    } = snapshot(db, action.history, binding)?;
    if !plan.matches(history, &policy, &facts, &status) {
        return Err(StoreError::StalePlan);
    }

    budget::check(db, next)?;
    write::apply(db, status.latest.is_none(), next)?;
    let after = frontier::load(db, history, binding)?;
    if after.latest.as_ref() != Some(next) || record::load(db)? != policy {
        return Err(StoreError::Corrupt);
    }
    let expected = match next.phase {
        NetworkPhase::Pending => Some(action.sequence),
        NetworkPhase::Confirmed | NetworkPhase::Unverified => status.last_issued,
    };
    if after.last_issued != expected || (!after.settled && after.published != status.published) {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

impl NetworkSessionStore for SqliteStore {
    fn session_snapshot(
        &self,
        history: History,
        binding: Binding,
    ) -> std::result::Result<NetworkSessionSnapshot, StoreFailure> {
        self.read(|db| snapshot(db, history, binding))
            .map_err(Into::into)
    }

    fn network_status(
        &self,
        history: History,
        binding: Binding,
    ) -> std::result::Result<NetworkStatus, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            frontier::load(db, history, binding)
        })
        .map_err(Into::into)
    }

    fn network_origin(
        &self,
        history: History,
        binding: Binding,
    ) -> std::result::Result<Option<NetworkAction>, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            Ok(read::pair(db, history, binding)?.map(|pair| pair.origin))
        })
        .map_err(Into::into)
    }

    fn commit_session(&self, plan: &SessionPlan) -> std::result::Result<(), StoreFailure> {
        let history = self.history;
        let plan = plan.clone();
        let urgent = match plan.next().phase {
            NetworkPhase::Confirmed | NetworkPhase::Unverified => true,
            NetworkPhase::Pending => plan.next().action.settings() == NetworkSettings::CLOSED,
        };
        self.writer
            .submit(urgent, move |db| commit(db, history, &plan))
            .map_err(Into::into)
    }
}
