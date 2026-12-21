//! Evaluate independent stop conditions without inferring completion from
//! traffic, treating zero downloads as a ratio, or rounding large counters.

use alloc::sync::Arc;

use super::{SharingStats, conditions::canonical, measurement::Measurement};
use crate::{Completion, DomainError};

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
    /// Suspend automatic sharing until reliable history or a different goal
    /// is available. Never claim success or automatically resume on a timer.
    HoldForRatio,
    /// Evidence is pending. Do not infer success. Re-evaluate on progress.
    Unknown,
}

use SharingDecision::{Continue, HoldForRatio, Stop, Unknown};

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

/// Read-only view of a validated goal for durable codecs. Rebuild through
/// the goal constructors to reject noncanonical or impossible conditions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharingRule<'a> {
    /// Stop irrespective of current counters.
    ManualStop,
    /// Apply no automatic threshold.
    Continuous,
    /// Stop when one condition has been proven.
    Any(&'a [SharingCondition]),
    /// Require every condition.
    All(&'a [SharingCondition]),
}

impl SharingGoal {
    /// Return the canonical operands, never the caller's ordering.
    pub fn rule(&self) -> SharingRule<'_> {
        match &self.0 {
            Policy::ManualStop => SharingRule::ManualStop,
            Policy::Continuous => SharingRule::Continuous,
            Policy::Any(items) => SharingRule::Any(items),
            Policy::All(items) => SharingRule::All(items),
        }
    }

    /// Immediate user-requested stop, regardless of selection or statistics.
    pub const MANUAL_STOP: Self = Self(Policy::ManualStop);
    /// No automatic stop. Authorization and resource constraints still apply.
    pub const CONTINUOUS: Self = Self(Policy::Continuous);

    /// Stop on the first satisfied condition. Reject empty lists, repeated
    /// quantities and zero operands. Correct the goal before retrying.
    pub fn any(conditions: &[SharingCondition]) -> Result<Self, DomainError> {
        canonical(conditions).map(|values| Self(Policy::Any(values)))
    }

    /// Require all thresholds. The input requirements are the same as for
    /// [Self::any].
    pub fn all(conditions: &[SharingCondition]) -> Result<Self, DomainError> {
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
        let decide = |term: &SharingCondition| term.evaluate(stats, completion);
        match &self.0 {
            Policy::ManualStop => Stop,
            Policy::Continuous => Continue,
            // A met alternative can conclude the policy even without a usable ratio.
            Policy::Any(terms) => terms
                .iter()
                .map(decide)
                .max_by_key(|item| match item {
                    Stop => 3,
                    HoldForRatio => 2,
                    Unknown => 1,
                    Continue => 0,
                })
                .unwrap_or(Unknown),
            // Other unmet requirements must never mask an unusable ratio.
            Policy::All(terms) => terms
                .iter()
                .map(decide)
                .max_by_key(|item| match item {
                    HoldForRatio => 3,
                    Continue => 2,
                    Unknown => 1,
                    Stop => 0,
                })
                .unwrap_or(Unknown),
        }
    }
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
                    // A clock gap alone does not affect the byte counters.
                    if !stats.upload.is_complete()
                        || !stats.download.is_complete()
                        || completion.is_some_and(Completion::wanted_complete)
                    {
                        return HoldForRatio;
                    }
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
