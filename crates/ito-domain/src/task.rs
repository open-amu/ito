//! The user controls intent. Only evidence can advance a dispatched creation.

mod control;
mod create;
mod error;
mod history;
mod lifecycle;
mod outcome;
mod pause;
mod progress;
mod quarantine;
mod remove;
mod restore;

use crate::{
    Attempt, ControlVersion, Execution, ExecutionId, Generation, OutputId, Revision, Session,
    SourceId, TaskId,
};

pub use create::{BindingAction, Creation};
pub use error::TransitionError;
use history::HistoricalWriters;
pub use lifecycle::ControlEffect;
pub use outcome::{CreateRejection, NonExecution, NonExecutionProof};
use quarantine::QuarantinedWriters;
pub use quarantine::{CreateOutcome, QuarantineAction};
pub use remove::Removal;

/// Immutable business inputs for a managed download.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Download {
    /// Authorized source version to fetch.
    pub source: SourceId,
    /// Managed output to reserve for the execution.
    pub output: OutputId,
}

/// Long-lived user intent. Removal is terminal for this task ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Desired {
    /// The user wants the download to run.
    Run,
    /// Suspend progress while retaining the execution and its output claim.
    /// The backend may still be running until a separate observation arrives.
    Paused,
    /// No new writer may be started. An existing writer may still need to stop.
    Removed,
}

/// Immutable snapshot. The only initial state is a new task with a pending create.
///
/// The fields stay private so a caller cannot construct a removed, dispatchable task.
///
/// ```
/// use ito_domain::{Desired, Task};
/// fn wants_run(task: &mut Task) -> bool {
///     task.desired() == Desired::Run
/// }
/// ```
///
/// ```compile_fail
/// use ito_domain::{Desired, Task};
/// fn wants_run(task: &mut Task) -> bool {
///     task.desired = Desired::Run;
///     task.desired() == Desired::Run
/// }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Task {
    execution: Execution,
    download: Download,
    control_version: ControlVersion,
    revision: Revision,
    desired: Desired,
    creation: Creation,
    // Returning to Ready must preserve the attempt and its proof in case a writer appears.
    last_unapplied: Option<(Attempt, NonExecutionProof)>,
    // The first conflict is immutable. Inventory can still reveal more writers.
    quarantined_writers: QuarantinedWriters,
    // A late discovery must not displace a newer delivery still in flight.
    historical_writers: HistoricalWriters,
    // A backup may predate dispatches that still have a live writer.
    frozen_after_restore: bool,
    // Actual pause state can lag behind the user's latest intent.
    paused_writers: pause::PausedWriters,
    released: bool,
}

impl Task {
    /// Begin a new ownership history. No I/O or identifier allocation occurs.
    pub fn new(task: TaskId, id: ExecutionId, session: Session, download: Download) -> Self {
        Self {
            execution: Execution {
                task,
                id,
                generation: Generation::FIRST,
                session,
            },
            download,
            control_version: ControlVersion::INITIAL,
            revision: Revision::INITIAL,
            desired: Desired::Run,
            creation: Creation::Ready,
            last_unapplied: None,
            quarantined_writers: QuarantinedWriters::default(),
            historical_writers: HistoricalWriters::default(),
            frozen_after_restore: false,
            paused_writers: None,
            released: false,
        }
    }

    /// Current execution, including its generation and backend epoch.
    pub fn execution(&self) -> Execution {
        self.execution
    }

    /// Source and managed container authorized for this execution.
    pub fn download(&self) -> Download {
        self.download
    }

    /// Concurrency token for user commands.
    pub fn control_version(&self) -> ControlVersion {
        self.control_version
    }

    /// Ordering token for durable projection changes.
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// User intent, which a backend result can never override.
    pub fn desired(&self) -> Desired {
        self.desired
    }

    /// Latest delivery state. Check [`Self::is_frozen`] for conflicts and
    /// recovery holds that do not replace the current delivery.
    pub fn creation(&self) -> Creation {
        self.creation
    }

    /// Reject observations and deliveries from other ownership histories.
    pub fn check_execution(&self, execution: Execution) -> Result<(), TransitionError> {
        if self.execution != execution {
            return Err(TransitionError::StaleExecution);
        }
        Ok(())
    }

    fn next_revision(&self) -> Result<Self, TransitionError> {
        let revision = self
            .revision
            .next()
            .ok_or(TransitionError::VersionExhausted)?;
        Ok(Self {
            revision,
            ..self.clone()
        })
    }
}

#[cfg(test)]
mod tests;
