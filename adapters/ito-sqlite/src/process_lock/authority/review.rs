//! A hidden process can become observable during this opening. Require a
//! fresh independent exit and a durable acknowledgement for just one task.

mod record;

use super::*;
use crate::{authority, projection, recovery};
use ito_domain::{Attempt, BindingId, Creation, Execution, Revision, Task, TaskId};
use ito_ports::{acceptance::Scope, store::Claim};
use ito_process_sys::{OwnerState, ProcessIdentity};
use rusqlite::Connection;
use sha2::{Digest, Sha256};

/// Start stamp of the last lifetime reservation holder. The holder
/// can have inherited an unresolved writer from an earlier process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HolderStart {
    /// Kernel clock ticks relative to boot in the original namespace.
    Linux(u64),
    /// Darwin process start in microseconds since the Unix epoch.
    Darwin(u64),
    /// Creation FILETIME in 100 ns units since 1601-01-01 UTC.
    Windows(u64),
}

/// Review for one unsettled call. Return every field unchanged.
/// A diagnostic with a time records confirmation, never a grant to write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExitReview {
    /// History and exact grant that requested this check.
    pub scope: Scope,
    /// Original task, generation and session.
    pub execution: Execution,
    /// Task revision at the check.
    pub revision: Revision,
    /// Original unanswered or applied creation attempt.
    pub attempt: Attempt,
    /// Absent only for an unanswered creation.
    pub binding: Option<BindingId>,
    /// Last lifetime lock holder, who may have inherited this obligation.
    pub holder_pid: u32,
    /// Start time in the holder's native time base.
    pub holder_start: HolderStart,
    /// Correlates this question with one opening and one authorization.
    pub nonce: [u8; 16],
    /// UTC seconds since the Unix epoch, absent for a pending review.
    pub verified_at: Option<u64>,
}

fn authorized(db: &Connection, scope: Scope, task: TaskId) -> Result<()> {
    authority::check(db, scope)?;
    if !authority::owns(db, scope, task)? {
        return Err(StoreError::Unauthorized);
    }
    Ok(())
}

fn unsettled(db: &Connection, scope: Scope, id: TaskId) -> Result<Option<Task>> {
    authorized(db, scope, id)?;
    let task = projection::task(db, id)?.ok_or(StoreError::Corrupt)?;
    if task.is_frozen()
        || task.is_released()
        || !recovery::can_dispatch(db)?
        || projection::claim(db, task.download().output)? != Claim::held_by(&task)
    {
        return Ok(None);
    }
    Ok(Some(task))
}

impl ExitReview {
    fn pending(scope: Scope, task: &Task, holder: ProcessIdentity, key: [u8; 16]) -> Option<Self> {
        let (attempt, binding) = match task.creation() {
            Creation::Bound(attempt, id) => (attempt, Some(id)),
            Creation::Uncertain(attempt) => (attempt, None),
            _ => return None,
        };
        let execution = task.execution();
        let revision = task.revision();
        let mut digest = Sha256::new().chain_update(key);
        for value in [
            scope.profile.get(),
            scope.epoch.get(),
            scope.principal.get(),
            scope.authorization.get(),
            execution.id.get(),
            revision.get(),
            attempt.get(),
        ] {
            digest.update(value.to_be_bytes());
        }
        let mut nonce = [0; 16];
        nonce.copy_from_slice(&digest.finalize()[..16]);
        let holder_start = if cfg!(windows) {
            HolderStart::Windows(holder.start)
        } else if cfg!(target_os = "linux") {
            HolderStart::Linux(holder.start)
        } else {
            HolderStart::Darwin(holder.start)
        };
        Some(Self {
            scope,
            execution,
            revision,
            attempt,
            binding,
            holder_pid: holder.pid,
            holder_start,
            nonce,
            verified_at: None,
        })
    }
}

impl SqliteStore {
    /// Read a task-specific question or the latest accepted diagnostic.
    /// Revalidate ownership even when the task was already released.
    pub fn exit_review(&self, scope: Scope, id: TaskId) -> Result<Option<ExitReview>> {
        self.read(|db| {
            if let Some(task) = unsettled(db, scope, id)?
                && let Some(process) = &self.process
                && let Some((holder, key)) =
                    process.with_owner(|owner| Ok(owner.prior.question(task.execution())))?
                && let Some(question) = ExitReview::pending(scope, &task, holder, key)
            {
                return Ok(Some(question));
            }
            record::last(db, scope, id)
        })
    }

    /// Reobserve the prior holder while exclusively reserved. Confirm
    /// only after the exact review commits. Settlement still needs all
    /// independent registration, lock, custody and task checks.
    pub fn verify_exit(&self, scope: Scope, question: ExitReview) -> Result<bool> {
        let execution = question.execution;
        let id = execution.task;
        let Some(task) = self.read(|db| unsettled(db, scope, id))? else {
            return Ok(false);
        };
        let process = self.process.as_ref().ok_or(StoreError::Unauthorized)?;
        let inspect = |owner: &mut Owner| {
            if !matches!(owner.store, Store::Open) {
                return Err(StoreError::Closed);
            }
            Ok(owner
                .prior
                .question(execution)
                .map(|(holder, key)| (holder, key, Arc::clone(&owner.file))))
        };
        let Some((holder, key, file)) = process.with_owner(inspect)? else {
            return Ok(false);
        };
        if ExitReview::pending(scope, &task, holder, key) != Some(question) {
            return Ok(false);
        }
        file.check()?;
        if !file.conflicts()? || holder.observe() != OwnerState::Gone {
            return Ok(false);
        }
        file.check()?;
        if process.with_owner(inspect)?.is_none() {
            return Ok(false);
        }
        let timestamp = self.clock.now();
        let accepted = ExitReview {
            verified_at: Some(timestamp),
            ..question
        };
        let expected = task.clone();
        let written = self
            .writer
            .submit(true, move |db| record::commit(db, &expected, accepted));
        match written {
            Ok(false) => return Ok(false),
            Err(error @ (StoreError::Commit(_) | StoreError::OutcomeUnknown)) => {
                let confirmed = self.read(|db| {
                    Ok(unsettled(db, scope, id)?.as_ref() == Some(&task)
                        && record::last(db, scope, id)? == Some(accepted))
                });
                if !matches!(confirmed, Ok(true)) {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
            Ok(true) => {}
        }
        #[cfg(test)]
        crate::process_lock::cut("after-review");
        process.with_owner(|owner| {
            Ok(matches!(owner.store, Store::Open) && owner.prior.confirm(execution, key))
        })
    }
}
