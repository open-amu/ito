//! Only an independent exit may end an unresolved call. Orderly closure
//! must have drained the confirmed picker before returning its handles.

use super::{exit, restart, scope, verify_shutdown};
use crate::{Result, SqliteStore, StoreError, commit, control, files, selection};
use ito_domain::{Binding, Creation, Selection, SelectionStatus, Task};
use ito_ports::{
    checkpoint::{RetirementProof, RetirementStore},
    files::{DrainLease, FileRoot, Manifest, Payload},
    store::{CommitPlan, History, StoreFailure, Write},
};
use rusqlite::Connection;

fn check_writer(
    db: &Connection,
    history: History,
    task: &Task,
    original: History,
    binding: Binding,
) -> Result<()> {
    if original != history
        || binding.attempt.execution != task.execution()
        || task.creation() != Creation::Bound(binding.attempt.number, binding.id)
        || control::pending(db, history, binding)?.is_some()
    {
        return Err(StoreError::StalePlan);
    }
    scope::active(db, binding)
}

fn closed(db: &Connection, history: History, task: &Task, binding: Binding) -> Result<()> {
    match (task.selection(), task.checkpoint_serial()) {
        (None, None) => Ok(()),
        // The current writer never received these priorities. A previous
        // seal still supplies counters, never a sample for this choice.
        (Some(SelectionStatus::Pending(_)), serial)
            if serial.is_none() || task.confirmed_selection().is_some() =>
        {
            Ok(())
        }
        (Some(SelectionStatus::Confirmed(_)), None)
            if task.rechecking() && task.writers().binding_paused(binding) == Some(true) =>
        {
            Ok(())
        }
        (Some(SelectionStatus::Confirmed(_)), Some(serial)) if !task.rechecking() => {
            verify_shutdown(db, history, task, binding, serial)
        }
        _ => Err(StoreError::StalePlan),
    }
}

fn retire(
    db: &Connection,
    history: History,
    plan: &CommitPlan,
    proof: &RetirementProof,
    manifest: &Manifest,
) -> Result<()> {
    let Write::Retire(owner) = plan.write() else {
        return Err(StoreError::InvalidPlan);
    };
    let task = plan.expected().ok_or(StoreError::InvalidPlan)?;
    scope::verify(db, history, task)?;
    if restart::next_execution(db, history)? != owner.id {
        return Err(StoreError::StalePlan);
    }
    let old = task.execution().id;
    files::check_held(db, old, manifest)?;
    selection::check_claims(db, old)?;
    match proof {
        RetirementProof::Stopped(stopped) => {
            check_writer(db, history, task, stopped.history, stopped.binding)?;
            closed(db, history, task, stopped.binding)?;
        }
        RetirementProof::Unsealed(writer) => {
            if plan.next().recorded_completion().is_some() {
                return Err(StoreError::InvalidPlan);
            }
            check_writer(db, history, task, writer.history(), writer.binding())?;
            if task.confirmed_selection().is_none() {
                // Losing a base-only group cannot excuse a stray seal.
                closed(db, history, task, writer.binding())?;
            }
        }
        RetirementProof::Exited(exit) => {
            if owner.session != exit.successor() {
                return Err(StoreError::StalePlan);
            }
            exit::check(db, history, task, exit)?;
        }
    }
    commit::retire(db, plan)
}

impl RetirementStore for SqliteStore {
    fn retirement_group(
        &self,
        history: History,
        task: &Task,
        binding: Binding,
    ) -> std::result::Result<(Selection, Manifest, Vec<Payload>), StoreFailure> {
        self.read(|db| {
            scope::verify(db, history, task)?;
            check_writer(db, history, task, history, binding)?;
            if task.is_frozen()
                || task.desired() == ito_domain::Desired::Removed
                || !matches!(task.selection(), Some(SelectionStatus::Pending(_)))
            {
                return Err(StoreError::StalePlan);
            }
            let prior = task.confirmed_selection().ok_or(StoreError::StalePlan)?;
            let group = scope::read(db, binding, prior)?;
            Ok((group.choice, group.base, group.payloads))
        })
        .map_err(Into::into)
    }

    fn retire<F: FileRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        proof: RetirementProof,
        lease: &DrainLease<F>,
    ) -> std::result::Result<(), StoreFailure> {
        let (profile, group) = lease.verified();
        if profile != history.profile {
            return Err(StoreFailure::Unauthorized);
        }
        let session = match &proof {
            RetirementProof::Stopped(stopped) => stopped.binding.attempt.execution.session,
            RetirementProof::Unsealed(writer) => writer.binding().attempt.execution.session,
            RetirementProof::Exited(exit) => exit.successor(),
        };
        self.check_process_registration(session)?;
        let group = group.clone();
        self.writer
            .submit(true, move |db| retire(db, history, &plan, &proof, &group))
            .map_err(Into::into)
    }
}

#[cfg(test)]
mod tests;
