//! Serialize control calls per binding, correlating reports in a later
//! transaction. The writer thread never holds a driver or waits on one.

mod action;
mod children;
mod evidence;
mod stop;

use ito_domain::{Binding, Task};
use ito_ports::{
    lifecycle::{
        Action, ActionKind, Failure, LifecycleStore, Progress, Proposal, Report, Snapshot,
    },
    service::History,
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Result, SqliteStore, StoreError, authority, projection, recovery};

pub(crate) use stop::{drained, recover};

fn failure(error: StoreError) -> Failure {
    if matches!(error, StoreError::UnmatchedEvidence) {
        Failure::UnmatchedEvidence
    } else {
        Failure::Storage(error.into())
    }
}

fn required(changes: usize) -> Result<()> {
    if changes != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

fn target(db: &Connection, binding: Binding) -> Result<(Task, bool)> {
    let owner = binding.attempt.execution;
    let task = projection::task(db, owner.task)?.ok_or(StoreError::UnmatchedEvidence)?;
    if owner != task.execution() {
        return Err(StoreError::UnmatchedEvidence);
    }
    let retired = db
        .query_row(
            "SELECT active=0 FROM bindings WHERE execution_id=?1 AND binding_id=?2
            AND attempt=?3 AND instance_id=?4 AND instance_epoch=?5",
            params![
                owner.id.get(),
                binding.id.get(),
                binding.attempt.number.get(),
                owner.session.instance.get(),
                owner.session.epoch.get()
            ],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(StoreError::UnmatchedEvidence)?;
    Ok((task, retired))
}

impl LifecycleStore for SqliteStore {
    fn lifecycle(
        &self,
        history: History,
        binding: Binding,
    ) -> std::result::Result<Snapshot, Failure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            let (task, retired) = target(db, binding)?;
            Ok(Snapshot {
                claim: projection::claim(db, task.download().output)?,
                pending: action::pending(db, history, binding)?,
                recovery_required: !recovery::can_dispatch(db)?,
                task,
                retired,
            })
        })
        .map_err(failure)
    }

    fn begin_control(
        &self,
        history: History,
        proposal: Proposal,
    ) -> std::result::Result<Action, Failure> {
        self.writer
            .transact(move |db| {
                authority::check_history(db, history)?;
                let binding = proposal.binding();
                let (task, retired) = target(db, binding)?;
                if retired
                    || Proposal::for_binding(&task, binding) != Some(proposal)
                    || !projection::claim(db, task.download().output)?
                        .permits_control(&task, binding)
                    || action::pending(db, history, binding)?.is_some()
                    || (proposal.kind() == ActionKind::Resume && !recovery::can_dispatch(db)?)
                {
                    return Err(StoreError::StalePlan);
                }
                action::reserve(db, history, proposal)
            })
            .map_err(failure)
    }

    fn finish_control(
        &self,
        history: History,
        expected: Action,
        report: Report,
    ) -> std::result::Result<Progress, Failure> {
        self.save_control(history, Some(expected), report)
    }

    fn record(&self, history: History, report: Report) -> std::result::Result<Progress, Failure> {
        self.save_control(history, None, report)
    }
}

impl SqliteStore {
    fn save_control(
        &self,
        history: History,
        expected: Option<Action>,
        report: Report,
    ) -> std::result::Result<Progress, Failure> {
        // Quarantine commits even though the caller receives an error.
        self.writer
            .transact(move |db| {
                authority::check_history(db, history)?;
                evidence::apply(db, history, expected, &report)
            })
            .map_err(failure)?
            .ok_or(Failure::UnmatchedEvidence)
    }
}
