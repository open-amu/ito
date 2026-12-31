//! A direct audit can only retain coverage. A change of physical
//! identities needs a separate exclusive lease through the commit.

use super::{
    CheckedWrite, CommitPlan, Scope, SqliteStore, StoreError, StoreFailure, WriteAuthority,
    authority,
};
use ito_domain::{Task, TaskId};
use ito_ports::files::{
    FileRoot, ReplaceMissing, ReplacementFiles, ReplacementLease, ReplacementStore,
};

fn authorize(db: &rusqlite::Connection, scope: Scope, task: TaskId) -> crate::Result<()> {
    authority::check(db, scope)?;
    if !authority::owns(db, scope, task)? {
        return Err(StoreError::Unauthorized);
    }
    if !crate::recovery::can_dispatch(db)? {
        return Err(StoreError::RecoveryRequired);
    }
    Ok(())
}

pub(crate) fn finish_recheck(
    db: &rusqlite::Connection,
    task: &Task,
    plan: &CommitPlan,
) -> crate::Result<()> {
    if plan.expected() != Some(task) {
        return Err(StoreError::StalePlan);
    }
    CheckedWrite::new(plan, WriteAuthority::DirectRecheck)?.record(db)
}

impl ReplacementStore for SqliteStore {
    fn replacement_files(
        &self,
        scope: Scope,
        task: &Task,
    ) -> Result<ReplacementFiles, StoreFailure> {
        self.read(|db| {
            authorize(db, scope, task.execution().task)?;
            crate::selection::replacement_files(db, task)
        })
        .map_err(Into::into)
    }

    /// Replace exactly the selected missing identities under exclusive
    /// custody. The host may recheck and retry this lease after Busy.
    fn replace_missing<F: FileRoot>(
        &self,
        scope: Scope,
        plan: CommitPlan,
        lease: &ReplacementLease<F>,
    ) -> Result<(), StoreFailure>
    where
        F::Drain: ReplaceMissing,
    {
        let (profile, base, before, after) = lease.verified();
        if profile != scope.profile {
            return Err(StoreFailure::Unauthorized);
        }
        // Losing the physical group invalidates this plan even if the
        // caller also renewed its grant since the previous inspection.
        match lease.check_pins() {
            Err(StoreFailure::Unauthorized) => return Err(StoreFailure::StalePlan),
            checked => checked?,
        }
        let base = std::sync::Arc::clone(base);
        let before = before.to_vec();
        let after = after.to_vec();
        self.writer
            .transact(move |db| {
                let checked = CheckedWrite::new(&plan, WriteAuthority::Replacement)?;
                authorize(db, scope, plan.next().execution().task)?;
                let task = plan.expected().ok_or(StoreError::InvalidPlan)?;
                crate::selection::replace_missing(db, task, &base, &before, &after)?;
                checked.record(db)
            })
            .map_err(Into::into)
    }
}
