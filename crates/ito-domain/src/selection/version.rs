//! Selection versions order requests independently of task control versions.

use core::num::NonZeroU64;

use crate::{DomainError, ManifestId};

/// Nonzero optimistic version scoped to one immutable content manifest.
///
/// ```
/// use ito_domain::SelectionVersion;
/// assert!(SelectionVersion::new(0).is_none());
/// ```
///
/// ```compile_fail
/// use ito_domain::SelectionVersion;
/// assert!(SelectionVersion::new(0).is_none());
/// let _ = SelectionVersion(core::num::NonZeroU64::MIN);
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SelectionVersion(NonZeroU64);

impl SelectionVersion {
    /// First explicit choice after metadata discovery.
    pub const INITIAL: Self = Self(NonZeroU64::MIN);

    /// Decode an external version, rejecting the unselected sentinel.
    pub fn new(value: u64) -> Option<Self> {
        NonZeroU64::new(value).map(Self)
    }

    /// Numeric value for durable keys and driver correlation.
    pub const fn get(self) -> u64 {
        self.0.get()
    }

    pub(crate) fn next(self) -> Result<Self, DomainError> {
        self.0
            .checked_add(1)
            .map(Self)
            .ok_or(DomainError::VersionExhausted)
    }
}

/// Identifies an immutable choice within one execution. Always correlate
/// with a binding and an action before accepting a priority observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SelectionKey {
    /// Identity of the content layout.
    pub manifest_id: ManifestId,
    /// Monotonic version of the requested set.
    pub selection_version: SelectionVersion,
}
