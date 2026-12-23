//! A supplement is a one-time credential projection, independent of task
//! revisions. Bind authority, writer and file layout before entering storage.

use super::CommitPlan;
use crate::{
    acceptance::Scope,
    files::FileIdentity,
    sources::{MetadataInput, SealedMetadata},
    store::{Claim, StoreFailure},
};
use alloc::boxed::Box;
use ito_domain::{Desired, Task};

/// The credential owner and layout are fixed before the conditional write.
///
/// ```
/// use ito_ports::sources::MetadataPlan;
/// fn root(plan: &MetadataPlan) { let _ = plan.write().root(); }
/// ```
/// ```compile_fail
/// use ito_ports::sources::MetadataPlan;
/// fn root(plan: &MetadataPlan) { let _ = plan.write().root(); }
/// fn forge(plan: &mut MetadataPlan) { plan.write.root = plan.write().root(); }
/// ```
pub struct MetadataGuard {
    scope: Scope,
    root: FileIdentity,
    task: Box<Task>,
    input: MetadataInput,
}

impl MetadataGuard {
    /// Authorization and store history at preflight.
    pub fn scope(&self) -> Scope {
        self.scope
    }
    /// Physical root checked before the credential call.
    pub fn root(&self) -> FileIdentity {
        self.root
    }
    /// Host-verified provenance and layout.
    pub fn input(&self) -> &MetadataInput {
        &self.input
    }
}

impl CommitPlan<SealedMetadata, MetadataGuard> {
    /// Only the current non-conflicting binding may supply the first batch.
    pub fn supplement(
        scope: Scope,
        root: FileIdentity,
        task: Box<Task>,
        input: MetadataInput,
        next: SealedMetadata,
    ) -> Result<Self, StoreFailure> {
        let owner = input.owner(scope.profile);
        if task.download().source != owner.source
            || task.execution() != input.binding().attempt.execution
            || !task.writers().contains(input.binding())
            || task.is_frozen()
            || task.desired() == Desired::Removed
            || next.sources().binding() != owner
            || next.manifest_id() != input.manifest().manifest_id()
        {
            return Err(StoreFailure::InvalidPlan);
        }
        Ok(Self {
            expected: None,
            next,
            write: MetadataGuard {
                scope,
                root,
                task,
                input,
            },
        })
    }

    /// Run after rechecking authorization, absence and the pinned layout.
    pub fn matches(&self, task: &Task, claim: Claim) -> bool {
        self.write.task.as_ref() == task && claim == Claim::held_by(task)
    }
}
