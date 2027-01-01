//! A removal has one immutable cleanup list. Its worker can acquire a
//! right only under a fresh exclusive drain after the claim is released.

mod consent;
pub(crate) use consent::Consent;
mod grant;
mod inventory;
mod member;
mod queue;

pub(crate) use inventory::{check, insert, replay, validate};

use crate::{Result, SqliteStore, StoreError, authority, commit, recovery};
use ito_domain::{Task, TaskId};
use ito_ports::{
    acceptance::{Receipt, Request, Scope},
    deletion::{
        DeletionId, DeletionKey, DeletionPhase, DeletionPlan, DeletionRecord, DeletionStore,
    },
    files::{DrainLease, FileIdentity, FileRoot, Manifest, Payload},
    store::{CommitPlan, History, StoreFailure},
};
use rusqlite::{Connection, OptionalExtension, params};
use std::sync::Arc;

impl DeletionStore for SqliteStore {
    fn deletion_review(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> std::result::Result<(Task, FileIdentity, Vec<Payload>), StoreFailure> {
        self.read(|db| inventory::review(db, scope, task))
            .map_err(Into::into)
    }

    fn commit_deletion(
        &self,
        request: Request,
        plan: CommitPlan,
        files: &[Payload],
    ) -> std::result::Result<Receipt, StoreFailure> {
        let consent = Consent::reviewed(files)?;
        let clock = Arc::clone(&self.clock);
        self.writer
            .submit(true, move |db| {
                commit::accept_deletion(db, clock.as_ref(), request, &plan, consent)
            })
            .map_err(Into::into)
    }

    fn deletion_status(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> std::result::Result<Vec<(DeletionKey, DeletionPhase)>, StoreFailure> {
        self.read(|db| {
            authorize(db, scope, task)?;
            let Some((grant, _)) = grant::load(db, task)? else {
                return Ok(Vec::new());
            };
            let mut status = Vec::new();
            queue::visit(db, &grant, |record| {
                // Restore invalidates the grant. A later effect on the
                // original branch need not have reached this backup.
                use DeletionPhase::*;
                let phase = match record.phase {
                    Removed | Skipped | Unknown => record.phase,
                    Pending | Isolating | Isolated | Erasing => {
                        if record.history == scope.history() {
                            record.phase
                        } else {
                            Unknown
                        }
                    }
                };
                status.push((record.member.key(), phase));
                Ok(())
            })?;
            Ok(status)
        })
        .map_err(Into::into)
    }

    fn next_deletion(
        &self,
        history: History,
        after: Option<DeletionId>,
    ) -> std::result::Result<Option<(DeletionRecord, Manifest)>, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            if !recovery::can_dispatch(db)? {
                return Ok(None);
            }
            let Some(raw) = db
                .prepare_cached(
                    "SELECT number FROM ready_deletions
                 WHERE store_epoch=?1 AND number>?2 ORDER BY number LIMIT 1",
                )?
                .query_row(
                    [history.epoch.get(), after.map_or(0, DeletionId::get)],
                    |row| row.get(0),
                )
                .optional()?
            else {
                return Ok(None);
            };
            let number = DeletionId::new(raw).ok_or(StoreError::Corrupt)?;
            let (record, base, _) = ready(db, history, number)?;
            Ok(Some((record, base)))
        })
        .map_err(Into::into)
    }

    fn commit_cleanup<F: FileRoot>(
        &self,
        history: History,
        plan: DeletionPlan,
        lease: &DrainLease<F>,
    ) -> std::result::Result<(), StoreFailure> {
        let (profile, base) = lease.verified();
        if profile != history.profile {
            return Err(StoreFailure::Unauthorized);
        }
        let base = Arc::clone(base);
        self.writer
            .transact(move |db| {
                authority::check_history(db, history)?;
                if !recovery::can_dispatch(db)? {
                    return Err(StoreError::RecoveryRequired);
                }
                let (current, actual, grant) = ready(db, history, plan.next().number)?;
                if actual != *base || !plan.matches(history, &current) {
                    return Err(StoreError::StalePlan);
                }
                queue::advance(db, &grant, plan.next())
            })
            .map_err(Into::into)
    }
}

fn authorize(db: &Connection, scope: Scope, task: TaskId) -> Result<()> {
    authority::check(db, scope)?;
    if !authority::owns(db, scope, task)? {
        return Err(StoreError::Unauthorized);
    }
    Ok(())
}

// Never assume a cursor still refers to available work. Removal does not
// by itself prove that session-exit or stop obligations were discharged.
fn ready(
    db: &Connection,
    history: History,
    number: DeletionId,
) -> Result<(DeletionRecord, Manifest, grant::Grant)> {
    let raw = db
        .prepare_cached("SELECT task_id FROM ready_deletions WHERE number=?1 AND store_epoch=?2")?
        .query_row(params![number.get(), history.epoch.get()], |row| row.get(0))
        .optional()?
        .ok_or(StoreError::StalePlan)?;
    let task = TaskId::new(raw).ok_or(StoreError::Corrupt)?;
    let (grant, manifest) = grant::load(db, task)?.ok_or(StoreError::Corrupt)?;
    let record = queue::load(db, &grant, number)?;
    if record.history != history {
        return Err(StoreError::WrongEpoch);
    }
    Ok((record, manifest, grant))
}
