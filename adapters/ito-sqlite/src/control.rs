//! Serialize control calls per binding, correlating reports in a later
//! transaction. The writer thread never holds a driver or waits on one.

mod action;
mod children;
mod reply;
mod stop;

use ito_domain::{Binding, Task};
use ito_ports::{
    control::{Action, ActionKind, ControlSnapshot, ControlStore, Progress, Proposal, Report},
    store::{History, StoreFailure},
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Result, SqliteStore, StoreError, authority, projection, recovery};

pub(crate) use stop::{drained, recover};

fn required(changes: usize) -> Result<()> {
    if changes != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

fn target(db: &Connection, binding: Binding) -> Result<(Task, bool)> {
    let owner = binding.attempt.execution;
    let task = projection::task(db, owner.task)?.ok_or(StoreError::UnmatchedBinding)?;
    if owner != task.execution() {
        return Err(StoreError::UnmatchedBinding);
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
        .ok_or(StoreError::UnmatchedBinding)?;
    Ok((task, retired))
}

impl ControlStore for SqliteStore {
    fn control_snapshot(
        &self,
        history: History,
        binding: Binding,
    ) -> std::result::Result<ControlSnapshot, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            let (task, retired) = target(db, binding)?;
            Ok(ControlSnapshot {
                claim: projection::claim(db, task.download().output)?,
                pending: action::pending(db, history, binding)?,
                recovery_required: !recovery::can_dispatch(db)?,
                task,
                retired,
            })
        })
        .map_err(Into::into)
    }

    fn begin_control(
        &self,
        history: History,
        proposal: Proposal,
    ) -> std::result::Result<Action, StoreFailure> {
        let urgent = match proposal.kind() {
            ActionKind::Stop => true,
            ActionKind::Pause | ActionKind::Resume => false,
        };
        self.writer
            .submit(urgent, move |db| {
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
            .map_err(Into::into)
    }

    fn finish_control(
        &self,
        history: History,
        expected: Action,
        report: Report,
    ) -> std::result::Result<Progress, StoreFailure> {
        self.save_control(history, Some(expected), report)
    }

    fn record_control(
        &self,
        history: History,
        report: Report,
    ) -> std::result::Result<Progress, StoreFailure> {
        self.save_control(history, None, report)
    }
}

impl SqliteStore {
    fn save_control(
        &self,
        history: History,
        expected: Option<Action>,
        report: Report,
    ) -> std::result::Result<Progress, StoreFailure> {
        // An unmatched reply must be retained even though the caller receives an error.
        self.writer
            .submit(true, move |db| {
                authority::check_history(db, history)?;
                reply::apply(db, history, expected, &report)
            })
            .map_err(StoreFailure::from)?
            .ok_or(StoreFailure::UnmatchedReply)
    }
}
