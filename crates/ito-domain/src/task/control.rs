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
        let must_pause = match self.desired() {
            Desired::Removed => return Some(ControlEffect::Stop),
            Desired::Paused => true,
            Desired::Run => self.restart_requires_pause(),
        };
        let paused = self.writers.binding_paused(binding)?;
        if must_pause && !paused {
            return Some(ControlEffect::Pause);
        }
        // A confirmed pause permits priority readback. Waiting for a resume
        // would strand a pending choice during an orderly close.
        if self.is_frozen() {
            return None;
        }
        match self.selection() {
            Some(super::SelectionStatus::Pending(key)) => Some(ControlEffect::Select(key)),
            Some(super::SelectionStatus::Confirmed(_)) | None => {
                (paused && !must_pause).then_some(ControlEffect::Resume)
            }
        }
    }
}
