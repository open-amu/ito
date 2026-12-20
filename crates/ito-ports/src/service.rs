//! Business commands, independent of transport, storage and ID allocation.

use ito_domain::{ControlVersion, Download, ExecutionId, RequestId, Session, TaskId};

/// Create a managed download. The request identifies the same intent on retry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Create {
    /// Scoped request reference supplied by the caller.
    pub request: RequestId,
    /// Immutable source and the intended managed output.
    pub download: Download,
}

/// New identities and routing chosen internally, separate from the caller's intent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Assignment {
    /// Fresh task identity, never a previously removed task.
    pub task: TaskId,
    /// First execution of this task.
    pub execution: ExecutionId,
    /// Backend selected for this execution.
    pub session: Session,
}

/// Terminate a task while retaining its files.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Remove {
    /// Removal has its own request, distinct from the create request.
    pub request: RequestId,
    /// Task whose intent must change.
    pub task: TaskId,
    /// Control version observed by the caller.
    pub expected: ControlVersion,
}
