//! Keep one eligibility rule for both initial policy and later edits.
//! A stored policy cannot authorize a driver call by itself.

use crate::{ProfileError, SharingPolicy};
use ito_ports::sharing::SharingIntent;

#[cfg(test)]
mod tests;

pub(super) fn managed(policy: &SharingPolicy) -> Result<SharingIntent, ProfileError> {
    let intent = SharingIntent::new(policy);
    intent
        .managed()
        .then_some(intent)
        .ok_or(ProfileError::UnsupportedSharing)
}
