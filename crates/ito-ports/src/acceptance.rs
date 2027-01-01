//! Business commands, independent of transport, storage and ID allocation.

mod host;
pub use host::HostTaskId;
mod request;
mod settings;
pub use settings::{QueueMove, TaskSetting};
mod store;

pub use crate::identity::{Authorization, OperationId, PrincipalId};
pub use request::{Command, Receipt, Request, Scope, WindowId};
pub use store::{AcceptanceStore, Admission};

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

/// Pause progress without abandoning the output or execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pause {
    /// Stable identity retained across retries.
    pub request: RequestId,
    /// Task whose intent must change.
    pub task: TaskId,
    /// Control version observed by the caller.
    pub expected: ControlVersion,
}

/// Resume progress without authorizing a second writer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Resume {
    /// Stable identity retained across retries.
    pub request: RequestId,
    /// Task whose intent must change.
    pub task: TaskId,
    /// Control version observed by the caller.
    pub expected: ControlVersion,
}

/// Verify the current selected files without changing run intent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Recheck {
    /// Stable identity retained across retries.
    pub request: RequestId,
    /// Owner of the current choice.
    pub task: TaskId,
    /// Control version of the files the user saw.
    pub expected: ControlVersion,
}

/// Change one task setting independently of its writer and network grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConfigureTask {
    /// Stable identity retained across retries.
    pub request: RequestId,
    /// Task that owns the setting.
    pub task: TaskId,
    /// Control version observed by the caller.
    pub expected: ControlVersion,
    /// Canonical operand retained through removal for replay.
    pub setting: TaskSetting,
}

/// Request a complete file selection for the current execution. This
/// header is meaningful only with the matching selection input and file
/// reservations. Submitting it alone cannot create or replay a receipt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Select {
    /// Stable identity retained across retries with the original file set.
    pub request: RequestId,
    /// Task that owns the manifest and its physical targets.
    pub task: TaskId,
    /// Task control version, independent of the file selection version.
    pub expected: ControlVersion,
}

/// Synchronous local service. A lost reply can be resolved by querying the
/// receipt or repeating the identical request, including its original window.
pub trait EngineService {
    /// Planning, authorization or persistence failure.
    type Error: core::error::Error;

    /// Return the original receipt on replay, or accept atomically.
    /// Reject any command that [requires an attachment](Command::requires_attachment)
    /// even on replay.
    fn submit(&self, request: Request) -> Result<Receipt, Self::Error>;

    /// Look up acceptance under current authorization, including after expiry.
    fn receipt(&self, scope: Scope, request: RequestId) -> Result<Option<Receipt>, Self::Error>;

    /// Read an owned projection visible to this caller.
    fn task(&self, scope: Scope, task: TaskId) -> Result<Option<ito_domain::Task>, Self::Error>;
}
