//! Bind a legacy attachment to the authorized snapshot and the existing
//! managed root. Attaching bytes cannot change intent or grant a writer.

use super::CommitPlan;
use crate::{
    acceptance::Scope,
    files::{FileIdentity, MAX_SLOTS},
    sources::MetainfoBytes,
    store::{Claim, StoreFailure},
};
use ito_domain::{Desired, FileManifest, Task, TaskId};

/// The caller supplies a trusted extraction. Storage compares its layout
/// with any durable choice before accepting the first attachment.
///
/// ```
/// use ito_ports::sources::MetainfoPlan;
/// fn owner(plan: &MetainfoPlan) { let _ = plan.write().task_id(); }
/// ```
/// ```compile_fail
/// use ito_ports::sources::MetainfoPlan;
/// fn owner(plan: &MetainfoPlan) { let _ = plan.write().task_id(); }
/// fn forge(plan: &mut MetainfoPlan) { plan.write.root = plan.write().root(); }
/// ```
pub struct MetainfoGuard {
    scope: Scope,
    root: FileIdentity,
    task: Task,
    layout: FileManifest,
}

impl MetainfoGuard {
    /// Recheck this grant before reading even a prior successful attachment.
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// Stable task key across executions.
    pub fn task_id(&self) -> TaskId {
        self.task.execution().task
    }

    /// Group owner at preflight.
    pub fn root(&self) -> FileIdentity {
        self.root
    }

    /// Layout derived from the input by the trusted extractor.
    pub fn layout(&self) -> &FileManifest {
        &self.layout
    }
}

impl CommitPlan<MetainfoBytes, MetainfoGuard> {
    /// Reject a removed or unresolved task. Retry only after reading
    /// the current task and recovering its full file claim.
    pub fn supply_metainfo(
        scope: Scope,
        root: FileIdentity,
        expected: Task,
        layout: FileManifest,
        metainfo: MetainfoBytes,
    ) -> Result<Self, StoreFailure> {
        if layout.slot_count() > MAX_SLOTS || layout.manifest_id().get() > i64::MAX as u64 {
            return Err(StoreFailure::OutOfRange);
        }
        if expected.is_frozen() || expected.desired() == Desired::Removed {
            return Err(StoreFailure::InvalidPlan);
        }
        Ok(Self {
            expected: None,
            next: metainfo,
            write: MetainfoGuard {
                scope,
                root,
                task: expected,
                layout,
            },
        })
    }

    /// Compare the full task and its live claim inside the writer transaction.
    pub fn matches(&self, task: &Task, claim: Claim) -> bool {
        &self.write.task == task && claim == Claim::held_by(task)
    }
}
