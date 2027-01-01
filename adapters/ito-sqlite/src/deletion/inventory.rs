//! A consent covers the complete allocation ledger at one control
//! version. After release compare immutable evidence, never a new scan.

use super::{
    Consent, authorize,
    grant::{self, Grant},
    member, queue,
};
use crate::{Result, StoreError, files, projection, recovery, selection};
use ito_domain::{Desired, Task, TaskId};
use ito_ports::{
    acceptance::{Receipt, Scope},
    deletion::{DeletionMember, DeletionPhase},
    files::{FileIdentity, MAX_SLOTS, Payload},
    store::{Claim, CommitPlan},
};
use rusqlite::Connection;

pub(super) fn review(
    db: &Connection,
    scope: Scope,
    task: TaskId,
) -> Result<(Task, FileIdentity, Vec<Payload>)> {
    let current = eligible(db, scope, task)?;
    let (base, items) =
        selection::saved::locations(db, &current, MAX_SLOTS)?.ok_or(StoreError::Corrupt)?;
    Ok((current, base.root, items))
}

fn eligible(db: &Connection, scope: Scope, task: TaskId) -> Result<Task> {
    authorize(db, scope, task)?;
    let current = projection::task(db, task)?.ok_or(StoreError::Corrupt)?;
    if current.desired() == Desired::Removed || current.is_released() {
        return Err(StoreError::StalePlan);
    }
    if current.is_frozen() || !recovery::can_dispatch(db)? {
        return Err(StoreError::RecoveryRequired);
    }
    if !grant::managed(db, task, current.execution().id)? {
        return Err(StoreError::InvalidPlan);
    }
    if projection::claim(db, current.download().output)? != Claim::held_by(&current) {
        return Err(StoreError::Corrupt);
    }
    Ok(current)
}

pub(crate) fn check(
    db: &Connection,
    scope: Scope,
    plan: &CommitPlan,
    consent: Consent,
) -> Result<()> {
    let prior = eligible(db, scope, plan.next().execution().task)?;
    if plan.expected() != Some(&prior) {
        return Err(StoreError::StalePlan);
    }
    let owner = prior.execution().id;
    selection::check_claims(db, owner)?;
    let mut current = Consent::default();
    selection::saved::visit(db, owner, MAX_SLOTS, |item| {
        current.include(&member::payload(&item)?);
        Ok(())
    })?;
    if current != consent {
        return Err(StoreError::StalePlan);
    }
    Ok(())
}

pub(crate) fn insert(
    db: &Connection,
    scope: Scope,
    receipt: Receipt,
    removed: &Task,
    consent: Consent,
) -> Result<()> {
    let execution = removed.execution().id;
    if !grant::managed(db, receipt.task, execution)? {
        // An independent host's manifest is not an internal group.
        return if consent.count == 0 {
            Ok(())
        } else {
            Err(StoreError::InvalidPlan)
        };
    }
    let base = files::load(db, execution)?.ok_or(StoreError::Corrupt)?;
    files::check_count(db, execution, base.artifacts.len())?;
    let grant = Grant::new(scope, receipt, execution, &base, consent.count);
    if consent.count > 0 {
        selection::saved::visit(db, execution, MAX_SLOTS, |item| {
            queue::insert(db, &grant, member::payload(&item)?)
        })?;
    }
    for index in 0..2 {
        queue::insert(db, &grant, DeletionMember::Internal { index })?;
    }
    grant.seal(db)?;
    verify(db, &grant, consent)
}

pub(crate) fn replay(
    db: &Connection,
    scope: Scope,
    receipt: Receipt,
    consent: Consent,
) -> Result<()> {
    let (grant, _) = grant::load(db, receipt.task)?.ok_or(StoreError::Corrupt)?;
    if grant.operation != receipt.operation
        || grant.scope.principal != scope.principal
        || grant.scope.history() != scope.history()
        || grant.payloads == 0
    {
        return Err(StoreError::Corrupt);
    }
    verify(db, &grant, consent)
}

fn verify(db: &Connection, grant: &Grant, consent: Consent) -> Result<()> {
    let mut recorded = Consent::default();
    queue::visit(db, grant, |record| {
        if matches!(record.member, DeletionMember::Payload { .. }) {
            recorded.include(&record.member);
        }
        Ok(())
    })?;
    if recorded != consent {
        return Err(StoreError::RequestConflict);
    }
    Ok(())
}

pub(crate) fn validate(db: &Connection) -> Result<()> {
    // Receipt headers also establish the existence of the queue after
    // pruning or release. Never infer a deletion from a plain removal.
    if db
        .prepare(
            "SELECT 1 FROM receipts r JOIN operations o USING(operation_id,task_id)
          LEFT JOIN managed_cleanup m USING(task_id)
          LEFT JOIN deletion_grants g ON g.operation_id=r.operation_id
         WHERE o.kind='remove' AND (m.task_id IS NOT NULL OR substr(r.fingerprint,1,1)=x'08')
           AND g.task_id IS NULL",
        )?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    let mut grants = db.prepare(
        "SELECT g.task_id,t.released FROM deletion_grants g JOIN tasks t USING(task_id)",
    )?;
    let mut rows = grants.query([])?;
    while let Some(row) = rows.next()? {
        let task = TaskId::new(row.get(0)?).ok_or(StoreError::Corrupt)?;
        let released = row.get::<_, bool>(1)?;
        let (grant, _) = grant::load(db, task)?.ok_or(StoreError::Corrupt)?;
        queue::visit(db, &grant, |record| {
            if !released && (record.phase != DeletionPhase::Pending || record.revision != 1) {
                return Err(StoreError::Corrupt);
            }
            if let DeletionMember::Payload { file, claim, .. } = &record.member {
                let allocated = selection::existing(db, grant.execution, &[*file])?
                    .pop()
                    .ok_or(StoreError::Corrupt)?;
                if allocated.artifact.identity != *claim
                    || (!released
                        && member::payload(&allocated).map_err(|_| StoreError::Corrupt)?
                            != record.member)
                {
                    return Err(StoreError::Corrupt);
                }
            }
            Ok(())
        })?;
    }
    Ok(())
}
