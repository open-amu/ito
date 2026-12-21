//! A verified writer remains addressable even when new deliveries are frozen.

use super::{Desired, DomainError, Task};
use crate::Binding;

/// Desired effect on one verified binding lifetime.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlEffect {
    /// Pause an active writer.
    Pause,
    /// Resume a paused writer.
    Resume,
    /// Change priorities under the payload barrier. Never resume implicitly.
    Select(crate::SelectionKey),
    /// Stop the writer and its children without deleting data.
    Stop,
}

impl Task {
    /// A previously authorized action may complete after a change in intent.
    pub fn observed_pause(&self, binding: Binding, paused: bool) -> Result<Self, DomainError> {
        if self.is_released() {
            return Err(DomainError::NotReady);
        }
        self.with_writers(self.writers.observe_pause(binding, paused)?)
    }

    /// Removal reaches every writer. Quarantine also permits pause, but
    /// only a verified, unfrozen current writer may resume. A backup needs
    /// a fresh phase observation before scheduling a new reversible control.
    pub fn binding_action(&self, binding: Binding) -> Option<ControlEffect> {
        if !self.writers.contains(binding) || (self.is_released() && !self.is_frozen()) {
            return None;
        }
        match self.desired() {
            Desired::Removed => Some(ControlEffect::Stop),
            Desired::Paused if self.writers.binding_paused(binding) == Some(false) => {
                Some(ControlEffect::Pause)
            }
            Desired::Paused
                if self.rechecking()
                    && !self.is_frozen()
                    && self.writers.binding_paused(binding) == Some(true) =>
            {
                match self.selection() {
                    Some(super::SelectionStatus::Pending(key)) => Some(ControlEffect::Select(key)),
                    Some(super::SelectionStatus::Confirmed(_)) | None => None,
                }
            }
            Desired::Run if !self.is_frozen() => match self.selection() {
                Some(super::SelectionStatus::Pending(key)) => Some(ControlEffect::Select(key)),
                Some(super::SelectionStatus::Confirmed(_)) | None => self
                    .writers
                    .binding_paused(binding)
                    .filter(|paused| *paused)
                    .map(|_| ControlEffect::Resume),
            },
            Desired::Paused | Desired::Run => None,
        }
    }
}
