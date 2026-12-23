//! New inputs follow the active admission policy. Old envelopes select
//! their original grammar directly, independent of today's routing rules.

pub(super) mod v1;

use super::SourceKind;

impl SourceKind {
    /// Check new input without retaining or logging it. This does not grant
    /// permission to resolve or dial the endpoint.
    pub fn accepts_endpoint(self, value: &str) -> bool {
        value.len() <= super::MAX_SOURCE_BYTES && v1::valid(self, value)
    }
}
