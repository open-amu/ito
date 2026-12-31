//! Canonical operands keep reordering and equivalent ratios from changing a goal.

use super::{SharingCondition, SharingDecision, SharingDecision::*, SharingTotals};
use crate::{Completion, DomainError};
use alloc::sync::Arc;

pub(super) fn canonical(
    input: &[SharingCondition],
) -> Result<Arc<[SharingCondition]>, DomainError> {
    use SharingCondition::*;
    if input.is_empty() {
        return Err(DomainError::InvalidSharingGoal);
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
            _ => return Err(DomainError::InvalidSharingGoal),
        };
        if slots[slot].replace(value).is_some() {
            return Err(DomainError::InvalidSharingGoal);
        }
    }
    Ok(slots.into_iter().flatten().collect())
}

impl SharingCondition {
    /// Explain which terms of a validated [crate::SharingGoal::rule] were met.
    /// The rule as a whole still decides whether to stop.
    pub fn evaluate(
        self,
        totals: SharingTotals,
        completion: Option<Completion>,
    ) -> SharingDecision {
        let reached = match self {
            Self::WantedComplete => match completion {
                Some(state) => state.wanted_complete(),
                None => return Unknown,
            },
            Self::UploadedBytes(bytes) => {
                return threshold(totals.uploaded_bytes(), totals.gaps().upload, bytes);
            }
            Self::ActiveMillis(ms) => {
                return threshold(totals.active_ms(), totals.gaps().active, ms);
            }
            Self::Ratio {
                uploaded,
                downloaded,
            } => {
                let Some((sent, received)) = totals.ratio() else {
                    // A clock gap alone does not affect the byte counters.
                    if totals.gaps().upload
                        || totals.gaps().download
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

fn threshold(total: u64, gap: bool, target: u64) -> SharingDecision {
    // A gap hides extra traffic or time. It cannot undo proven progress.
    // Only absolute thresholds have this property, never a ratio.
    if total >= target {
        Stop
    } else if gap {
        Unknown
    } else {
        Continue
    }
}
