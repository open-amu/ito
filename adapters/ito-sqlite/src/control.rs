//! Serialize control calls per binding, correlating reports in a later
//! transaction. The writer thread never holds a driver or waits on one.

mod action;
mod children;
mod reply;
mod selection;
mod stop;
#[cfg(test)]
mod tests;

use ito_domain::{Binding, Task};
use ito_ports::{
    control::{
        Action, ActionKind, ControlSnapshot, ControlStore, Pending, Progress, Proposal, Report,
    },
    files::{Manifest, Payload},
    store::{History, StoreFailure},
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Result, SqliteStore, StoreError, authority, projection, recovery};

pub(crate) use action::pending;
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

// Recheck the same proposal under both send rights. A selection additionally
// needs the pinned group rechecked before this transaction may reserve a key.
fn verify_action(db: &Connection, history: History, binding: Binding) -> Result<Proposal> {
    authority::check_history(db, history)?;
    let (task, retired) = target(db, binding)?;
    let pending = action::pending(db, history, binding)?;
    let proposal = Proposal::for_pending(&task, binding, pending).ok_or(StoreError::StalePlan)?;
    if retired
        || !projection::claim(db, task.download().output)?.permits_control(&task, binding)
        || proposal
            .interrupted_selection()
            .is_some_and(|a| a.history != history)
        || (proposal.requires_verified_history() && !recovery::can_dispatch(db)?)
    {
        return Err(StoreError::StalePlan);
    }
    Ok(proposal)
}

impl ControlStore for SqliteStore {
    fn control_snapshot(
        &self,
        history: History,
        binding: Binding,
    ) -> std::result::Result<ControlSnapshot, StoreFailure> {
        self.writer.flush_deferred()?;
        self.read(|db| {
            authority::check_history(db, history)?;
            let (task, retired) = target(db, binding)?;
            let pending = if retired { None } else { action::pending(db, history, binding)? };
            let inspection_slots = match pending {
                Some(Pending::Inspect { action: Action { kind: ActionKind::Select(key), .. }, .. }) => {
                    let length = db.query_row(
                        "SELECT length(layout) FROM content_layouts WHERE execution_id=?1 AND manifest_id=?2",
                        [binding.attempt.execution.id.get(), key.manifest_id.get()],
                        |row| row.get(0),
                    )?;
                    crate::selection::slot_count(length)?
                }
                _ => 0,
            };
            Ok(ControlSnapshot {
                claim: projection::claim(db, task.download().output)?,
                pending,
                inspection_slots,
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
        self.grant_control(history, proposal, None)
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
    // Both entry points must resolve an ambiguous send grant before any
    // other writer can claim the same binding or reuse a rolled-back key.
    fn grant_control(
        &self,
        history: History,
        proposal: Proposal,
        pinned: Option<(Manifest, Vec<Payload>)>,
    ) -> std::result::Result<Action, StoreFailure> {
        let (urgent, selected) = match (proposal.kind(), pinned) {
            (ActionKind::Stop, None) => (true, None),
            (ActionKind::Pause | ActionKind::Resume, None) => (false, None),
            (ActionKind::Select(key), Some(group)) => (false, Some((key, group))),
            _ => return Err(StoreFailure::InvalidPlan),
        };
        self.writer
            .submit_checked(
                urgent,
                move |db| {
                    let binding = proposal.binding();
                    if verify_action(db, history, binding)? != proposal {
                        return Err(StoreError::StalePlan);
                    }
                    if let Some((key, group)) = selected {
                        let (_, base, payloads) = crate::selection::files(db, binding, key)?;
                        if (base, payloads) != group {
                            return Err(StoreError::StalePlan);
                        }
                    }
                    action::reserve(db, history, proposal)
                },
                Some(action::GRANT),
            )
            .map_err(Into::into)
    }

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
