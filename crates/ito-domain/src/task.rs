//! Only user commands change intent. Only evidence can advance a dispatched creation.

mod checkpoint;
mod control;
mod create;
mod intent;
mod outcome;
mod phase;
mod quarantine;
mod rebuild;
mod recheck;
mod remove;
mod selection;
mod writers;

use crate::{
    Attempt, ControlVersion, DomainError, Execution, ExecutionId, Generation, OutputId, Revision,
    Session, SourceId, TaskId,
};

pub use checkpoint::RetirementCompletion;
pub use control::ControlEffect;
pub use create::{BindingAction, Creation};
pub use outcome::{CreateOutcome, CreateRejection, NonExecution, NonExecutionProof};
use phase::Phase;
pub use quarantine::QuarantineAction;
pub use recheck::Recheck;
pub use remove::Removal;
pub use selection::{SelectionHistory, SelectionStatus};
pub use writers::Writers;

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

/// Initial intent is part of admission. It cannot include removal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Start {
    /// Allow the first writer to be dispatched.
    Run,
    /// Wait for a resume without giving up the initial choice.
    Paused,
}

impl Start {
    fn desired(self) -> Desired {
        match self {
            Self::Run => Desired::Run,
            Self::Paused => Desired::Paused,
        }
    }
}

/// Immutable snapshot. The only initial state is a new task with a pending create.
///
/// A caller cannot replace the writer set on an existing snapshot.
///
/// ```
/// use ito_domain::Task;
/// fn same_writers(task: &mut Task, other: &Task) -> bool {
///     task.writers() == other.writers()
/// }
/// ```
///
/// ```compile_fail
/// use ito_domain::Task;
/// fn same_writers(task: &mut Task, other: &Task) -> bool {
///     task.writers = other.writers().clone();
///     task.writers() == other.writers()
/// }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Task {
    download: Download,
    control_version: ControlVersion,
    revision: Revision,
    phase: Phase,
    recheck: Recheck,
    checkpoint: checkpoint::State,
    writers: Writers,
    selection: Option<selection::Head>,
}

impl Task {
    /// Begin a new ownership history. No I/O or identifier allocation occurs.
    pub fn new(task: TaskId, id: ExecutionId, session: Session, download: Download) -> Self {
        let execution = Execution {
            task,
            id,
            generation: Generation::FIRST,
            session,
        };
        Self {
            download,
            control_version: ControlVersion::INITIAL,
            revision: Revision::INITIAL,
            phase: Phase::Claimed(Desired::Run),
            writers: Writers::new(execution),
            selection: None,
            recheck: Recheck::Idle,
            checkpoint: checkpoint::State::Empty,
        }
    }

    /// Current execution, including its generation and backend epoch.
    pub fn execution(&self) -> Execution {
        self.writers.execution()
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
        self.phase.desired()
    }

    /// Latest delivery state. Check [`Self::is_frozen`] for conflicts and
    /// recovery holds that do not replace the current delivery.
    pub fn creation(&self) -> Creation {
        self.writers.creation(self.desired())
    }

    /// Highest delivery number used, retained even after proof of non-execution.
    pub fn last_attempt(&self) -> Option<Attempt> {
        self.writers.last_attempt()
    }

    /// Verified writer lifetimes and their latest pause observations.
    pub fn writers(&self) -> &Writers {
        &self.writers
    }

    /// Reject observations and deliveries from other ownership histories.
    pub fn check_execution(&self, execution: Execution) -> Result<(), DomainError> {
        if self.execution() != execution {
            return Err(DomainError::StaleExecution);
        }
        Ok(())
    }

    fn next_revision(&self) -> Result<Self, DomainError> {
        self.with_writers(self.writers.clone())
    }

    fn with_writers(&self, writers: Writers) -> Result<Self, DomainError> {
        // A witnessed create exit retires the entire in-process session.
        // A delayed reply belongs in isolation, never on this tombstone.
        if self.is_released() && matches!(self.creation(), Creation::Uncertain(_)) {
            return Err(DomainError::UnexpectedAttempt);
        }
        let revision = self.revision.next().ok_or(DomainError::VersionExhausted)?;
        Ok(Self {
            revision,
            writers,
            ..*self
        })
    }
}

#[cfg(test)]
mod tests;
