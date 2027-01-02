//! Validate and deduplicate before the first host key operation. The
//! original URL spelling, including case and escaping in credentials, matters.

use super::{MAX_SOURCE_BYTES, MAX_SOURCES, SourceError, SourceKind, endpoint};
use alloc::{boxed::Box, vec::Vec};
use core::fmt;

impl SourceKind {
    pub(super) fn accepts(self, tier: u16) -> bool {
        endpoint::v1::tier(self, tier)
    }
}

/// A validated host-only input. Do not log the value.
pub struct SourceEntry {
    kind: SourceKind,
    tier: u16,
    value: Box<str>,
}

impl SourceEntry {
    /// Protocol role.
    pub fn kind(&self) -> SourceKind {
        self.kind
    }
    /// Zero-based tier for trackers.
    pub fn tier(&self) -> u16 {
        self.tier
    }
    /// Sensitive input for the profile vault.
    pub fn value(&self) -> &str {
        &self.value
    }
}

/// Ordered first occurrences. Do not share between requests or retain after sealing.
///
/// ```
/// use ito_ports::sources::SourceList;
/// let list = SourceList::new();
/// assert!(list.entries().is_empty());
/// ```
/// ```compile_fail
/// use ito_ports::sources::SourceList;
/// let list = SourceList::new();
/// assert!(list.entries().is_empty());
/// let _ = list.entries;
/// ```
#[derive(Default)]
pub struct SourceList {
    entries: Vec<SourceEntry>,
    supplied: usize,
    discarded: usize,
}

impl fmt::Debug for SourceList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SourceList")
            .field("count", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl SourceList {
    /// Start a bounded list, shared across all source fields in one input.
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply limits before deduplication. Repeated trackers keep the first
    /// tier and position. A different role is a different protocol operation.
    pub fn push(&mut self, kind: SourceKind, tier: u16, value: &str) -> Result<(), SourceError> {
        self.insert(kind, tier, value.as_bytes(), false)?;
        Ok(())
    }

    /// Consider one optional discovery field. A missing value means decoding
    /// failed. Keep the first 128 usable endpoints. Count discarded values
    /// without retaining them. Return true only for a new entry.
    pub fn consider(
        &mut self,
        kind: SourceKind,
        tier: u16,
        value: Option<&[u8]>,
    ) -> Result<bool, SourceError> {
        self.insert(kind, tier, value.unwrap_or_default(), true)
    }

    fn insert(
        &mut self,
        kind: SourceKind,
        tier: u16,
        value: &[u8],
        optional: bool,
    ) -> Result<bool, SourceError> {
        let over = value.len() > MAX_SOURCE_BYTES || usize::from(tier) >= MAX_SOURCES;
        if !optional && (self.supplied >= MAX_SOURCES || over) {
            return Err(SourceError::Limit);
        }
        if !kind.accepts(tier) && !(optional && kind == SourceKind::Tracker) {
            return Err(SourceError::Invalid);
        }
        if optional && (over || self.entries.len() == MAX_SOURCES) {
            // Retained entries are nonempty and bounded. Only a duplicate
            // of such an entry can be skipped without a diagnostic.
            if value.is_empty()
                || value.len() > MAX_SOURCE_BYTES
                || !self
                    .entries
                    .iter()
                    .any(|e| e.kind == kind && e.value.as_bytes() == value)
            {
                self.discarded = self.discarded.checked_add(1).ok_or(SourceError::Limit)?;
            }
            return Ok(false);
        }
        let supplied = self.supplied.checked_add(1).ok_or(SourceError::Limit)?;
        let Some(value) = core::str::from_utf8(value)
            .ok()
            .filter(|url| kind.accepts_endpoint(url))
        else {
            if !optional {
                return Err(SourceError::Invalid);
            }
            self.discarded = self.discarded.checked_add(1).ok_or(SourceError::Limit)?;
            self.supplied = supplied;
            return Ok(false);
        };
        self.supplied = supplied;
        if self
            .entries
            .iter()
            .any(|e| e.kind == kind && e.value() == value)
        {
            return Ok(false);
        }
        self.entries.push(SourceEntry {
            kind,
            tier,
            value: value.into(),
        });
        Ok(true)
    }

    /// Number of rejected or excess optional endpoints, excluding duplicates. This
    /// diagnostic carries no credentials and does not affect replay.
    pub fn discarded(&self) -> usize {
        self.discarded
    }

    /// Sources to seal, in stable admission order.
    pub fn entries(&self) -> &[SourceEntry] {
        &self.entries
    }
}
