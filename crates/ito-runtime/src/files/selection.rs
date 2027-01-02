//! Extend the original container only with a verified layout. Acceptance
//! grants no permission to initiate transfers or communicate with the backend.

use ito_engine::{PlanError, plan_select};
use ito_ports::{
    acceptance::{Command, Receipt, Request},
    files::{
        PayloadLease, PayloadRoot, SelectionAdmission, SelectionInput, SelectionOrigin,
        SelectionStore,
    },
    store::StoreFailure,
};

use super::{Files, group_bytes};
use crate::ServiceError;

// Include the serialized slot, its entry and the indexed layout.
pub(crate) const LAYOUT_SLOT_BYTES: usize = 128;

// Two copies of both physical groups plus the indexed and serialized layout.
pub(crate) fn selection_bytes(width: usize) -> Result<usize, StoreFailure> {
    // Two snapshots of prior reserved paths overlap during revalidation.
    let prior = width
        .checked_mul(2 * (size_of::<String>() + ito_ports::files::MAX_PATH_BYTES))
        .ok_or(StoreFailure::OutOfRange)?;
    initial_bytes(width, width)?
        .checked_add(prior)
        .ok_or(StoreFailure::OutOfRange)
}

// The first choice has no earlier files or reservations. Its immutable
// membership and layout already bound every candidate through readback.
pub(super) fn initial_bytes(members: usize, slots: usize) -> Result<usize, StoreFailure> {
    group_bytes(members)?
        .checked_mul(4)
        .and_then(|groups| groups.checked_add(slots.checked_mul(LAYOUT_SLOT_BYTES)?))
        .ok_or(StoreFailure::OutOfRange)
}

impl<S: SelectionStore, F: PayloadRoot> Files<'_, S, F> {
    /// Supply independently verified metainfo or binding metadata. Replay the same
    /// request after an uncertain commit. Failed attempts can leave empty
    /// unclaimed files. Drop releases all temporary pins before returning.
    pub fn select(&self, request: Request, input: SelectionInput) -> Result<Receipt, ServiceError> {
        let Command::Select(command) = request.command else {
            return Err(StoreFailure::InvalidPlan.into());
        };
        if request.scope.history() != self.history || self.root.profile() != self.history.profile {
            return Err(StoreFailure::Unauthorized.into());
        }
        let width = input.choice().manifest().slot_count();
        let prepaid = selection_bytes(width)?;
        let mut permit = self.scheduler.request(&request, prepaid)?;
        let _admission = self.scheduler.begin_admission()?;
        let admission = self.store.prepare_selection(request.clone(), &input)?;
        // Only a fresh, authorized operation can see the previous physical group.
        if let SelectionAdmission::Fresh { base, .. } = &admission {
            let width = width.max(base.artifacts.len());
            permit.charge(selection_bytes(width)? - prepaid)?;
            permit.check_selection_budget(&admission, width)?;
        }
        let (task, base, mut existing, names) = match admission {
            SelectionAdmission::Replay(receipt) => return Ok(receipt),
            SelectionAdmission::Missing => return Err(PlanError::TaskNotFound.into()),
            SelectionAdmission::Fresh {
                task,
                base,
                existing,
                names,
            } => (task, base, existing, names),
        };
        let choice = input.choice();
        let plan = plan_select(command, Some(&task), choice)?;
        match input.origin() {
            SelectionOrigin::Writer(binding) if task.writers().contains(binding) => {}
            SelectionOrigin::Metainfo(_) if task.can_select_before_dispatch() => {}
            _ => return Err(StoreFailure::UnmatchedBinding.into()),
        }
        if base.root != self.root.identity()? {
            return Err(StoreFailure::Unauthorized.into());
        }
        // The first read only located the guard. A handoff could have
        // completed before we acquired it, leaving the directory intact.
        // Recheck while drain is excluded, before creating even empty files.
        let _guard = self.root.guard_payloads(&base)?;
        match self.store.prepare_selection(request.clone(), &input)? {
            SelectionAdmission::Replay(receipt) => return Ok(receipt),
            SelectionAdmission::Missing => return Err(PlanError::TaskNotFound.into()),
            SelectionAdmission::Fresh {
                task: current,
                base: claimed,
                existing: held,
                names: confirmed,
            } => {
                if current != task || claimed != base || held != existing || confirmed != names {
                    return Err(StoreFailure::StalePlan.into());
                }
            }
        }
        let missing: Vec<_> = choice
            .files()
            .iter()
            .copied()
            .filter(|file| {
                existing
                    .binary_search_by_key(&file.get(), |item| item.file_id.get())
                    .is_err()
            })
            .collect();
        if !missing.is_empty() {
            let prepared = self
                .root
                .prepare_payloads(&base, &missing, names.as_ref())?;
            if prepared.iter().map(|file| file.file_id).ne(missing) {
                return Err(StoreFailure::InvalidPlan.into());
            }
            existing.extend(prepared);
            existing.sort_unstable_by_key(|file| file.file_id.get());
        }
        if existing
            .iter()
            .map(|file| file.file_id)
            .ne(choice.files().iter().copied())
        {
            return Err(StoreFailure::InvalidPlan.into());
        }
        let lease = PayloadLease::acquire(self.root, base, existing)?;
        Ok(self.store.commit_selection(request, plan, input, &lease)?)
    }
}
