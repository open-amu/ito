//! Acceptance plans keep a scoped request alongside each intent change.

use ito_domain::{DomainError, Task};

use super::{CommitPlan, Write};
use crate::acceptance::{Assignment, ConfigureSharing, Create, Pause, Recheck, Remove, Resume};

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
            write: Write::Create(command.request, None),
        }
    }

    /// Attach the initial choice to an already checked, fresh creation.
    /// An update or a second choice must never enter this transaction.
    pub fn with_initial(
        self,
        initial: crate::files::InitialSelection,
    ) -> Result<Self, crate::store::StoreFailure> {
        use crate::store::StoreFailure;
        let Write::Create(request, None) = self.write else {
            return Err(StoreFailure::InvalidPlan);
        };
        initial.check()?;
        let owner = self.next.execution();
        let next = Task::add(
            owner.task,
            owner.id,
            owner.session,
            self.next.download(),
            initial.start,
            initial.input.choice(),
        )
        .map_err(|_| StoreFailure::InvalidPlan)?;
        Ok(Self {
            expected: None,
            next,
            write: Write::Create(request, Some(alloc::boxed::Box::new(initial))),
        })
    }

    /// Save pause intent even when the driver call is still in flight.
    pub fn pause(current: &Task, command: Pause) -> Result<Self, DomainError> {
        Ok(Self::update(
            current,
            current.pause(command.task, command.expected)?,
            Write::Pause(command.request),
        ))
    }

    /// Resume under a fresh control version, retaining all outstanding work.
    pub fn resume(current: &Task, command: Resume) -> Result<Self, DomainError> {
        Ok(Self::update(
            current,
            current.resume(command.task, command.expected)?,
            Write::Resume(command.request),
        ))
    }

    /// Request verification of the latest choice without changing it.
    pub fn recheck(current: &Task, command: Recheck) -> Result<Self, DomainError> {
        Ok(Self::update(
            current,
            current.request_recheck(command.task, command.expected)?,
            Write::Recheck(command.request),
        ))
    }

    /// Record a changed policy independently of a worker checkpoint.
    /// The transaction must compare the previous policy before acceptance.
    pub fn configure_sharing_intent(
        current: &Task,
        command: ConfigureSharing,
    ) -> Result<Self, DomainError> {
        if !command.policy.managed() {
            return Err(DomainError::InvalidSharingGoal);
        }
        Ok(Self::update(
            current,
            current.configure_sharing(command.task, command.expected)?,
            Write::ConfigureSharing(command.request, command.policy),
        ))
    }

    /// Encode an authorized removal against the supplied snapshot.
    pub fn remove(current: &Task, command: Remove) -> Result<Self, DomainError> {
        let (next, obligation) = current.remove(command.task, command.expected)?;
        Ok(Self::update(
            current,
            next,
            Write::Remove(command.request, obligation),
        ))
    }
}
