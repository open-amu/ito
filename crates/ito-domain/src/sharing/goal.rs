//! Evaluate independent stop conditions without inferring completion from
//! traffic, treating zero downloads as a ratio, or rounding large counters.

use alloc::sync::Arc;

use super::{SharingStats, measurement::Measurement};
use crate::{Completion, TransitionError};

/// Requested thresholds. A goal validates all operands together before use.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharingCondition {
    /// Stop when the current selection is confirmed complete.
    WantedComplete,
    /// Absolute upload threshold, including for previously imported content.
    UploadedBytes(u64),
    /// Exact positive upload-to-download ratio, for example 3 to 2.
    Ratio {
        /// Numerator of the requested ratio.
        uploaded: u64,
        /// Denominator of the requested ratio.
        downloaded: u64,
    },
    /// Minimum duration of proven active sharing in milliseconds.
    ActiveMillis(u64),
}

/// A policy decision only. Stopping a writer still requires a separate command
/// and a matching reply.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharingDecision {
    /// No stop is requested by the goal.
    Continue,
    /// The goal requests a stop. Retain the files.
    Stop,
    /// Do not infer success. Obtain missing evidence or change the goal.
    Unknown,
}

use SharingDecision::{Continue, Stop, Unknown};

/// Validated policy with at most one threshold per independent quantity.
///
/// ```
/// use ito_domain::{SharingCondition, SharingGoal};
/// let goal = SharingGoal::any(&[SharingCondition::WantedComplete]).expect("valid goal");
/// ```
///
/// ```compile_fail
/// use ito_domain::{SharingCondition, SharingGoal};
/// let goal = SharingGoal::any(&[SharingCondition::WantedComplete]).expect("valid goal");
/// let _ = goal.0;
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SharingGoal(Policy);

#[derive(Clone, Debug, Eq, PartialEq)]
enum Policy {
    ManualStop,
    Continuous,
    Any(Arc<[SharingCondition]>),
    All(Arc<[SharingCondition]>),
}

impl SharingGoal {
    /// Immediate user-requested stop, regardless of selection or statistics.
    pub const MANUAL_STOP: Self = Self(Policy::ManualStop);
    /// No automatic stop. Authorization and resource constraints still apply.
    pub const CONTINUOUS: Self = Self(Policy::Continuous);

    /// Stop on the first satisfied condition. Reject empty lists, repeated
    /// quantities and zero operands. Correct the goal before retrying.
    pub fn any(conditions: &[SharingCondition]) -> Result<Self, TransitionError> {
        canonical(conditions).map(|values| Self(Policy::Any(values)))
    }

    /// Require all thresholds. The input requirements are the same as for
    /// [Self::any].
    pub fn all(conditions: &[SharingCondition]) -> Result<Self, TransitionError> {
        canonical(conditions).map(|values| Self(Policy::All(values)))
    }

    /// Pass only current, independently verified completion. Supply no value
    /// until the current selection is confirmed. A satisfied alternative or
    /// a failed requirement can still decide despite missing evidence.
    pub fn evaluate(
        &self,
        stats: &SharingStats,
        completion: Option<Completion>,
    ) -> SharingDecision {
        let (conditions, decisive, otherwise) = match &self.0 {
            Policy::ManualStop => return Stop,
            Policy::Continuous => return Continue,
            Policy::Any(conditions) => (conditions, Stop, Continue),
            Policy::All(conditions) => (conditions, Continue, Stop),
        };
        let mut result = otherwise;
        for condition in conditions.iter() {
            let decision = condition.evaluate(stats, completion);
            if decision == decisive {
                return decisive;
            }
            if decision == Unknown {
                result = Unknown;
            }
        }
        result
    }
}

fn canonical(input: &[SharingCondition]) -> Result<Arc<[SharingCondition]>, TransitionError> {
    use SharingCondition::*;
    if input.is_empty() {
        return Err(TransitionError::InvalidSharingGoal);
    }
    let mut slots = [None; 4];
    for &condition in input {
        let (slot, value) = match condition {
            WantedComplete => (0, condition),
            UploadedBytes(n) if n > 0 => (1, condition),
            ActiveMillis(n) if n > 0 => (2, condition),
            Ratio {
                uploaded,
                downloaded,
            } if uploaded > 0 && downloaded > 0 => {
                let mut a = uploaded;
                let mut b = downloaded;
                while b != 0 {
                    (a, b) = (b, a % b);
                }
                (
                    3,
                    Ratio {
                        uploaded: uploaded / a,
                        downloaded: downloaded / a,
                    },
                )
            }
            _ => return Err(TransitionError::InvalidSharingGoal),
        };
        if slots[slot].replace(value).is_some() {
            return Err(TransitionError::InvalidSharingGoal);
        }
    }
    Ok(slots.into_iter().flatten().collect())
}

impl SharingCondition {
    fn evaluate(self, stats: &SharingStats, completion: Option<Completion>) -> SharingDecision {
        let reached = match self {
            Self::WantedComplete => match completion {
                Some(state) => state.wanted_complete(),
                None => return Unknown,
            },
            Self::UploadedBytes(bytes) => return threshold(stats.upload, bytes),
            Self::ActiveMillis(ms) => return threshold(stats.active, ms),
            Self::Ratio {
                uploaded,
                downloaded,
            } => {
                let Some((sent, received)) = stats.ratio() else {
                    return Unknown;
                };
                // Each product of two u64 operands fits in u128 exactly.
                u128::from(sent) * u128::from(downloaded)
                    >= u128::from(received) * u128::from(uploaded)
            }
        };
        if reached { Stop } else { Continue }
    }
}

fn threshold(counter: Measurement, target: u64) -> SharingDecision {
    // A gap hides extra traffic or time. It cannot undo proven progress.
    // Only absolute thresholds have this property, never a ratio.
    if counter.total() >= target {
        return Stop;
    }
    match counter {
        Measurement::LowerBound(_) => Unknown,
        Measurement::Exact(_) => Continue,
    }
}
