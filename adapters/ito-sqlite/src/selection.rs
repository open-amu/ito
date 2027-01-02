//! The current selection is a bounded projection. The physical mappings
//! and exact operation fingerprints remain immutable across reselection.

mod add;
mod displaced;
mod inherited;
mod layout;
mod persist;
mod preselection;
mod projection;
mod read;
mod requested;
pub(crate) mod saved;
mod validate;

#[cfg(test)]
mod tests;

use crate::{SqliteStore, StoreError, commit, control, files, recovery};
use ito_domain::{Desired, ExecutionId, SelectionStatus, Task};
use ito_ports::{
    acceptance::{Admission, Receipt, Request},
    files::{
        PayloadLease, PayloadRoot, SelectionAdmission, SelectionInput, SelectionOrigin,
        SelectionStore,
    },
    store::{CommitPlan, History, StoreFailure},
};
use rusqlite::Connection;

pub(crate) use add::{host_digest, start, validate as validate_add};
pub(crate) use displaced::{displaced, displaced_choice};
pub(crate) use inherited::{inherited_base, inherited_group};
pub(crate) use layout::{decode as decode_layout, encode as encode_layout, slot_count};
pub(crate) use persist::persist;
pub(crate) use preselection::{bind, default_source, effective, validate_default};
pub(crate) use projection::{confirm, invalidate, rebuild, reject};
pub(crate) use read::{check_replay, existing, files, span};
pub(crate) use saved::{replace_missing, replacement_files};
pub(crate) use validate::validate;

fn check_owner(
    db: &Connection,
    history: History,
    task: &Task,
    input: &SelectionInput,
) -> crate::Result<()> {
    let binding = match input.origin() {
        SelectionOrigin::Writer(binding) if task.writers().contains(binding) => Some(binding),
        SelectionOrigin::Metainfo(content) if task.can_select_before_dispatch() => {
            crate::sources::metainfo::check_registration(db, task.execution().task, Some(content))?;
            if !task.inherited_selection()
                && let Some(key) = task.latest_selection()
                && preselection::load(db, task.execution().id, key.selection_version)?.manifest()
                    != input.choice().manifest()
            {
                return Err(StoreError::StalePlan);
            }
            None
        }
        _ => return Err(StoreError::UnmatchedBinding),
    };
    if !recovery::can_dispatch(db)? || task.is_frozen() {
        return Err(StoreError::RecoveryRequired);
    }
    if task.desired() == Desired::Removed {
        return Err(StoreError::StalePlan);
    }
    if task.latest_selection().is_none() || binding.is_none() {
        crate::sources::check_layout(db, task.execution().task, input.choice().manifest())?;
        if task.needs_full_recheck() && db.prepare_cached(
            "SELECT 1 FROM retirements r JOIN content_layouts l ON l.execution_id=r.layout_execution
             WHERE r.execution_id=?1 AND (l.manifest_id!=?2 OR l.layout!=?3)",
        )?.exists(rusqlite::params![
            task.execution().id.get(),
            input.choice().manifest_id().get(),
            encode_layout(input.choice().manifest())
        ])? {
            return Err(StoreError::StalePlan);
        }
        return Ok(());
    }
    // The first rejection can leave no effective priorities. The original
    // layout remains authoritative, but those files can be requested again.
    let effective = task.selection().map(SelectionStatus::key);
    if let Some(key) = effective.or(task.latest_selection()) {
        let binding = binding.ok_or(StoreError::UnmatchedBinding)?;
        let (previous, _, _) = files(db, binding, key)?;
        if previous.manifest() != input.choice().manifest() {
            return Err(StoreError::StalePlan);
        }
        if effective.is_some()
            && previous.files() == input.choice().files()
            && key != input.choice().key()
        {
            // Same files with a new version explicitly request a recheck.
            // A pause intent alone cannot fence a late resume or selection.
            let latest = task.latest_selection().ok_or(StoreError::Corrupt)?;
            if task.confirmed_selection() != Some(key)
                || task.desired() != Desired::Paused
                || task.writers().binding_paused(binding) != Some(true)
                || control::pending(db, history, binding)?.is_some()
                || previous.for_recheck(latest).as_ref() != Ok(input.choice())
            {
                return Err(StoreError::InvalidPlan);
            }
        }
    }
    Ok(())
}

pub(crate) fn check_claims(db: &Connection, execution: ExecutionId) -> crate::Result<()> {
    if db
        .prepare_cached(
            "SELECT 1 FROM payloads p LEFT JOIN payload_claims c
        USING(execution_id,file_token) WHERE p.execution_id=?1 AND c.file_token IS NULL",
        )?
        .exists([execution.get()])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

impl SelectionStore for SqliteStore {
    fn prepare_selection(
        &self,
        request: Request,
        input: &SelectionInput,
    ) -> Result<SelectionAdmission, StoreFailure> {
        self.read(|db| {
            let task =
                match commit::prepare_selection(db, self.clock.as_ref(), request.clone(), input)? {
                    Admission::Replay(receipt) => return Ok(SelectionAdmission::Replay(receipt)),
                    Admission::Intent(None) => return Ok(SelectionAdmission::Missing),
                    Admission::Intent(Some(task)) => task,
                    _ => return Err(StoreError::InvalidPlan),
                };
            check_owner(db, request.scope.history(), &task, input)?;
            let execution = task.execution().id;
            let base = files::load(db, execution)?.ok_or(StoreError::InvalidPlan)?;
            files::check_held(db, execution, &base)?;
            let existing = read::existing(db, execution, input.choice().files())?;
            let names = saved::names(db, task.execution(), input.choice(), &existing)?;
            Ok(SelectionAdmission::Fresh {
                task: Box::new(task),
                base,
                existing,
                names,
            })
        })
        .map_err(Into::into)
    }

    fn commit_selection<F: PayloadRoot>(
        &self,
        request: Request,
        plan: CommitPlan,
        input: SelectionInput,
        lease: &PayloadLease<F>,
    ) -> Result<Receipt, StoreFailure> {
        let (profile, base, payloads) = lease.verified();
        if profile != request.scope.profile {
            return Err(StoreFailure::Unauthorized);
        }
        let clock = self.clock.clone();
        let pinned = (base.clone(), payloads.to_vec());
        self.writer
            .transact(move |db| {
                // Check authority and replay before the pin. An earlier attempt
                // could already have committed and even released this claim.
                let task =
                    match commit::prepare_selection(db, clock.as_ref(), request.clone(), &input)? {
                        Admission::Replay(receipt) => return Ok(receipt),
                        Admission::Intent(Some(task)) => task,
                        Admission::Intent(None) => return Err(StoreError::Unauthorized),
                        _ => return Err(StoreError::InvalidPlan),
                    };
                check_owner(db, request.scope.history(), &task, &input)?;
                files::check_held(db, task.execution().id, &pinned.0)?;
                commit::accept_selection(db, clock.as_ref(), request, &plan, &input, &pinned.1)
            })
            .map_err(Into::into)
    }
}
