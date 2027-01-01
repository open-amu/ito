//! Rebuild a sharing goal from owned inputs before policy admission. No
//! unchecked operand may reach a command, even through a nested record.

use super::invalid;
use crate::{SharingCondition, SharingGoal, SharingPolicy, SharingRule};

#[uniffi::remote(Enum)]
enum SharingCondition {
    WantedComplete,
    UploadedBytes(u64),
    Ratio { uploaded: u64, downloaded: u64 },
    ActiveMillis(u64),
}

/// Owned description of the requested stopping rule. Validation and
/// canonical ordering belong to [SharingGoal].
#[derive(uniffi::Enum)]
pub enum SharingInputs {
    /// Stop regardless of the current counters.
    ManualStop,
    /// No automatic stop.
    Continuous,
    /// Stop once a condition is met.
    Any(Vec<SharingCondition>),
    /// Stop once every condition is met.
    All(Vec<SharingCondition>),
}

uniffi::custom_type!(SharingGoal, SharingInputs, {
    remote,
    lower: |goal| match goal.rule() {
        SharingRule::ManualStop => SharingInputs::ManualStop,
        SharingRule::Continuous => SharingInputs::Continuous,
        SharingRule::Any(terms) => SharingInputs::Any(terms.to_vec()),
        SharingRule::All(terms) => SharingInputs::All(terms.to_vec()),
    },
    try_lift: |inputs| match inputs {
        SharingInputs::ManualStop => Ok(SharingGoal::MANUAL_STOP),
        SharingInputs::Continuous => Ok(SharingGoal::CONTINUOUS),
        SharingInputs::Any(terms) => SharingGoal::any(&terms).map_err(|_| invalid().into()),
        SharingInputs::All(terms) => SharingGoal::all(&terms).map_err(|_| invalid().into()),
    },
});

#[uniffi::remote(Enum)]
enum SharingPolicy {
    Disabled,
    DuringDownload(SharingGoal),
    Seed(SharingGoal),
    Always(SharingGoal),
}
