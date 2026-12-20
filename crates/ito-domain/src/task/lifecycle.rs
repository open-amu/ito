//! A verified writer remains addressable even when new deliveries are frozen.

use super::{Creation, Desired, Task};
use crate::{Binding, CreateAttempt};

/// Desired effect on one verified binding lifetime.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlEffect {
    /// Pause an active writer.
    Pause,
    /// Resume a paused writer.
    Resume,
    /// Stop the writer and its children without deleting data.
    Stop,
}

impl Task {
    /// All verified lifetimes, including retired writers retained for correlation.
    pub fn bindings(&self) -> impl Iterator<Item = Binding> + '_ {
        let current = self.last_attempt().map(|number| CreateAttempt {
            execution: self.execution,
            number,
        });
        let bound = match self.creation {
            Creation::Bound(number, id) => Some(Binding {
                attempt: CreateAttempt {
                    execution: self.execution,
                    number,
                },
                id,
            }),
            _ => None,
        };
        let conflicts = current.into_iter().flat_map(move |attempt| {
            self.quarantined_writers()
                .iter()
                .map(move |&id| Binding { attempt, id })
        });
        bound
            .into_iter()
            .chain(conflicts)
            .chain(self.historical_writers().iter().copied())
    }

    /// A binding ID alone cannot establish membership in an execution.
    pub fn has_binding(&self, binding: Binding) -> bool {
        if self.execution != binding.attempt.execution {
            return false;
        }
        let id = binding.id.get();
        if self.last_attempt() == Some(binding.attempt.number) {
            self.creation == Creation::Bound(binding.attempt.number, binding.id)
                || self
                    .quarantined_writers()
                    .binary_search_by_key(&id, |b| b.get())
                    .is_ok()
        } else {
            let older = self.historical_writers();
            older
                .binary_search_by_key(&id, |b| b.id.get())
                .is_ok_and(|i| older[i] == binding)
        }
    }

    /// Removal reaches every writer. Quarantine also permits pause, but
    /// only a verified, unfrozen current writer may resume. A backup needs
    /// a fresh phase observation before scheduling a new reversible control.
    pub fn binding_action(&self, binding: Binding) -> Option<ControlEffect> {
        if !self.has_binding(binding) || (self.is_released() && !self.is_frozen()) {
            return None;
        }
        match self.desired {
            Desired::Removed => Some(ControlEffect::Stop),
            Desired::Paused if self.binding_paused(binding) == Some(false) => {
                Some(ControlEffect::Pause)
            }
            Desired::Run if !self.is_frozen() && self.binding_paused(binding) == Some(true) => {
                Some(ControlEffect::Resume)
            }
            _ => None,
        }
    }
}
