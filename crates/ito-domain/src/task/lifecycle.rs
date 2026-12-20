//! Only verified writers receive control calls. Removal includes writers
//! retained by quarantine or discovered on a superseded delivery.

use super::{Creation, Desired, Task};
use crate::Binding;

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
    /// Select the effect to perform after earlier control calls have settled.
    /// A frozen task may stop verified writers but cannot resume writing.
    pub fn binding_action(&self, binding: Binding) -> Option<ControlEffect> {
        if self.execution != binding.attempt.execution || (self.is_released() && !self.is_frozen())
        {
            return None;
        }
        let current = self.creation == Creation::Bound(binding.attempt.number, binding.id);
        match self.desired {
            Desired::Removed => {
                let quarantined = self.last_attempt() == Some(binding.attempt.number)
                    && self.quarantined_writers().contains(&binding.id);
                (current || quarantined || self.historical_writers().contains(&binding))
                    .then_some(ControlEffect::Stop)
            }
            Desired::Paused if current && !self.is_paused() => Some(ControlEffect::Pause),
            Desired::Run if current && self.is_paused() && !self.is_frozen() => {
                Some(ControlEffect::Resume)
            }
            _ => None,
        }
    }
}
