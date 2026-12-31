//! Conditional admission and the durable client receipt boundary.

use super::{Receipt, Request, Scope};
use crate::store::{Claim, CommitPlan, StoreFailure};
use ito_domain::{ExecutionId, OutputId, RequestId, Task, TaskId};

/// One admission snapshot. A create may reserve identities durably. This
/// grants no claim, dispatch permission, or receipt before acceptance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Admission {
    /// Already accepted with the same immutable parameters.
    Replay(Receipt),
    /// The output was already claimed. No new identities were reserved.
    Occupied(OutputId),
    /// Reserved identities and current ownership of the requested output.
    Create {
        /// Unused task identity to recheck at commit.
        task: TaskId,
        /// Unused execution identity.
        execution: ExecutionId,
        /// Output ownership observed alongside the reserved identities.
        claim: Claim,
    },
    /// Current visible target for pause, resume, recheck, sharing or an attached selection.
    Intent(Option<Task>),
    /// Current visible removal target, if any.
    Remove(Option<Task>),
}

/// Durable acceptance boundary. The adapter serializes writes. Readers see
/// only committed facts and do not hold a transaction across planning.
pub trait AcceptanceStore {
    /// Resolve a replay before checking a new request's preconditions.
    /// Selections require a separate port with the original file input.
    fn prepare(&self, request: Request) -> Result<Admission, StoreFailure>;

    /// Recheck scope, replay, window, snapshot and claim in the write transaction.
    /// The supplied plan must describe exactly this request. A selection
    /// header alone cannot authorize a commit or a replay.
    fn commit(&self, request: Request, plan: CommitPlan) -> Result<Receipt, StoreFailure>;

    /// Read the original receipt under current authorization.
    fn receipt(&self, scope: Scope, request: RequestId) -> Result<Option<Receipt>, StoreFailure>;

    /// Read the current projection, hiding tasks owned by other principals.
    fn task(&self, scope: Scope, task: TaskId) -> Result<Option<Task>, StoreFailure>;
}
