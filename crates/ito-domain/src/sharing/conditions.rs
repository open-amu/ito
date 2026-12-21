//! Canonical operands keep reordering and equivalent ratios from changing a goal.

use super::SharingCondition;
use crate::DomainError;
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
