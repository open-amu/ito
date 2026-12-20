//! Acceptance plans keep a scoped request alongside each intent change.

use ito_domain::{Task, TransitionError};

use super::{CommitPlan, Write};
use crate::acceptance::{Assignment, Create, Pause, Remove, Resume};

impl CommitPlan {
    /// Initial projection, conditional on an unused task ID and free output.
    pub fn create(command: Create, assignment: Assignment) -> Self {
        Self {
            expected: None,
            next: Task::new(
                assignment.task,
                assignment.execution,
                assignment.session,
                command.download,
            ),
            write: Write::Create(command.request),
        }
    }

    /// Save pause intent even when the driver call is still in flight.
    pub fn pause(current: &Task, command: Pause) -> Result<Self, TransitionError> {
        Ok(Self::update(
            current,
            current.pause(command.task, command.expected)?,
            Write::Pause(command.request),
        ))
    }

    /// Resume under a fresh control version, retaining all outstanding work.
    pub fn resume(current: &Task, command: Resume) -> Result<Self, TransitionError> {
        Ok(Self::update(
            current,
            current.resume(command.task, command.expected)?,
            Write::Resume(command.request),
        ))
    }

    /// Encode an authorized removal against the supplied snapshot.
    pub fn remove(current: &Task, command: Remove) -> Result<Self, TransitionError> {
        let (next, obligation) = current.remove(command.task, command.expected)?;
        Ok(Self::update(
            current,
            next,
            Write::Remove(command.request, obligation),
        ))
    }
}
