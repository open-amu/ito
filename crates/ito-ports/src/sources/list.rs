//! Validate and deduplicate before the first host key operation. The
//! original URL spelling, including case and escaping in credentials, matters.

use super::{MAX_SOURCE_BYTES, MAX_SOURCES, SourceError, SourceKind, endpoint};
use alloc::{boxed::Box, vec::Vec};
use core::fmt;

impl SourceKind {
    pub(super) fn accepts(self, tier: u16) -> bool {
        match self {
            Self::Tracker => usize::from(tier) < MAX_SOURCES,
            Self::WebSeed | Self::HttpSeed | Self::ExplicitPeer => tier == 0,
        }
    }

    fn code(self) -> u8 {
        match self {
            Self::Tracker => 1,
            Self::WebSeed => 2,
            Self::HttpSeed => 3,
            Self::ExplicitPeer => 4,
        }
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
    /// failed within the byte limit. Invalid endpoints consume an input slot
    /// without entering the sealed list. Return true only for a new entry.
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
        if self.supplied >= MAX_SOURCES
            || value.len() > MAX_SOURCE_BYTES
            || usize::from(tier) >= MAX_SOURCES
        {
            return Err(SourceError::Limit);
        }
        if !kind.accepts(tier) {
            return Err(SourceError::Invalid);
        }
        let supplied = self.supplied.checked_add(1).ok_or(SourceError::Limit)?;
        let Some(value) = core::str::from_utf8(value)
            .ok()
            .filter(|url| endpoint::valid(kind, url))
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

    /// Number of unusable optional endpoints, excluding duplicates. This
    /// diagnostic carries no credentials and does not affect replay.
    pub fn discarded(&self) -> usize {
        self.discarded
    }

    /// Sources to seal, in stable admission order.
    pub fn entries(&self) -> &[SourceEntry] {
        &self.entries
    }

    /// Feed the exact versioned list to the host's keyed authenticator,
    /// without allocating another plaintext buffer. Integers are big endian.
    pub fn authenticate(&self, mut feed: impl FnMut(&[u8])) {
        feed(b"ito.sources.v1");
        feed(&(self.entries.len() as u64).to_be_bytes());
        for entry in &self.entries {
            feed(&[entry.kind.code()]);
            feed(&entry.tier.to_be_bytes());
            feed(&(entry.value.len() as u64).to_be_bytes());
            feed(entry.value.as_bytes());
        }
    }
}
