//! Output reservations are scoped to one execution, even after removal.

use ito_domain::{Binding, Execution, OutputId, Task};

/// Output ownership read in the same snapshot as the task.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Claim {
    /// No overlapping reservation was found for this specific output.
    Free(OutputId),
    /// The reservation belongs to one execution.
    Held {
        /// Managed container covered by the reservation.
        output: OutputId,
        /// Execution authorized to write.
        owner: Execution,
    },
    /// Ownership could not be verified.
    Unknown,
}

impl Claim {
    /// A released tombstone can only contain a proven late writer. This
    /// never transfers the claim away from its current owner.
    pub fn released_output(self, task: &Task) -> bool {
        if !task.is_released() {
            return false;
        }
        match self {
            Self::Free(output) => output == task.download().output,
            Self::Held { output, owner } => {
                output == task.download().output && owner != task.execution()
            }
            Self::Unknown => false,
        }
    }

    /// Only an exact stop can cross the terminal release boundary.
    pub fn permits_control(self, task: &Task, binding: Binding) -> bool {
        if task.is_released() {
            self.released_output(task)
                && task.binding_action(binding) == Some(ito_domain::ControlEffect::Stop)
        } else {
            self == Self::held_by(task)
        }
    }

    /// The exact reservation required for a change to an existing task.
    pub fn held_by(task: &Task) -> Self {
        Self::Held {
            output: task.download().output,
            owner: task.execution(),
        }
    }
}
