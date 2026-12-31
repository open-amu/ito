//! A host can return the displayed facts. Only this open profile can
//! supply the independent inventory again at the reviewed watermark.

use super::{ManagedProfile, ProfileError, Shared};
use crate::{History, Session, TaskId};
use ito_ports::recovery::{ProfileInventory, RecoveryStore, RecoverySurvey};
use ito_runtime::Recovery;

/// One in-place restoration, including containers absent from its backup.
/// Every field must be returned unchanged. This data alone grants no authority.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestoreReview {
    /// Replacement storage history.
    pub history: History,
    /// Original history shared by the backup and the displaced owner.
    pub previous: History,
    /// Position in the replacement history at the time of inspection.
    pub watermark: u64,
    /// Sessions independently accounted for, including dispatches after backup.
    pub sessions: Vec<Session>,
    /// Original task containers represented in the backup, including released tasks.
    pub tasks: Vec<TaskId>,
    /// Later containers retained on disk without adopting or deleting them.
    pub additional: Vec<TaskId>,
    /// Identifies the restoring open, even after a repeated restore.
    pub nonce: [u8; 16],
}

impl ManagedProfile {
    /// Inspect a clean in-place restore. None means there is no pending
    /// barrier or Ito lacks independent evidence. Reopening loses this survey.
    pub fn restore_review(&self) -> Result<Option<RestoreReview>, ProfileError> {
        self.shared.call(|| {
            let _admission = self.shared.scheduler.admit_metainfo()?;
            review(&self.shared)
        })
    }

    /// Confirm the original program is closed and its volume is under
    /// exclusive control. Recheck the independent records and every group.
    /// False means this review did not authorize a verification.
    pub fn verify_restore(&self, expected: &RestoreReview) -> Result<bool, ProfileError> {
        self.shared.call(|| {
            let shared = &self.shared;
            let _admission = shared.scheduler.admit_metainfo()?;
            let Some(current) = review(shared)? else {
                return Ok(false);
            };
            if current != *expected {
                return Ok(false);
            }
            let evidence = Checked { shared, current };
            Ok(Recovery::new(
                &*shared.store,
                shared.store.history(),
                &evidence,
                &shared.scheduler,
            )
            .verify_restore()?)
        })
    }
}

fn review(shared: &Shared) -> Result<Option<RestoreReview>, ProfileError> {
    let history = shared.store.history();
    let Some(watermark) = shared.store.recovery_watermark(history)? else {
        return Ok(None);
    };
    let Some(original) = shared.lock.restore_inventory(history)? else {
        return Ok(None);
    };
    if original.watermark != watermark {
        return Ok(None);
    }
    if !shared
        .root()?
        .check_containers(original.containers.iter().map(|(_, group)| group))?
    {
        return Ok(None);
    }
    shared.ensure_open()?;
    let tasks = original
        .containers
        .iter()
        .filter_map(|(task, _)| {
            original
                .additional
                .binary_search_by_key(&task.get(), |t| t.get())
                .is_err()
                .then_some(*task)
        })
        .collect();
    Ok(Some(RestoreReview {
        history,
        previous: original.previous,
        watermark,
        sessions: original.sessions.clone(),
        tasks,
        additional: original.additional.clone(),
        nonce: original.nonce,
    }))
}

struct Checked<'a> {
    shared: &'a Shared,
    current: RestoreReview,
}

impl RecoverySurvey for Checked<'_> {
    fn survey(&self, history: History) -> Option<ProfileInventory> {
        // Recovery has just taken the watermark it will require at commit.
        // An intervening change must not refresh an older confirmation.
        if history != self.current.history
            || self.shared.store.recovery_watermark(history).ok()?? != self.current.watermark
        {
            return None;
        }
        Some(ProfileInventory {
            history,
            sessions: self.current.sessions.clone(),
            writers: Vec::new(),
        })
    }
}
