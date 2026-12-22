//! Structural checks apply equally to new envelopes and cold reads.
//! The vault alone authenticates the ciphertext and its context.

use super::{
    MAX_CIPHERTEXT_BYTES, MAX_SOURCES, SourceBinding, SourceContext, SourceError, SourceKind,
    SourceList,
};
use alloc::{boxed::Box, vec::Vec};

/// A ciphertext and its non-secret dispatch metadata.
///
/// ```
/// use ito_ports::sources::{SealedEntry, SourceKind};
/// let e = SealedEntry::new(SourceKind::Tracker, 0, vec![1]).expect("bounded");
/// ```
/// ```compile_fail
/// use ito_ports::sources::{SealedEntry, SourceKind};
/// let e = SealedEntry::new(SourceKind::Tracker, 0, vec![1]).expect("bounded");
/// let _ = SealedEntry { tier: u16::MAX, ..e };
/// ```
#[derive(Eq, PartialEq)]
pub struct SealedEntry {
    kind: SourceKind,
    tier: u16,
    ciphertext: Box<[u8]>,
}

impl core::fmt::Debug for SealedEntry {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SealedEntry")
            .field("kind", &self.kind)
            .field("tier", &self.tier)
            .finish_non_exhaustive()
    }
}

impl SealedEntry {
    /// Accept only representable, nonempty envelopes.
    pub fn new(kind: SourceKind, tier: u16, ciphertext: Vec<u8>) -> Option<Self> {
        (super::endpoint::v1::tier(kind, tier)
            && (1..=MAX_CIPHERTEXT_BYTES).contains(&ciphertext.len()))
        .then(|| Self {
            kind,
            tier,
            ciphertext: ciphertext.into_boxed_slice(),
        })
    }

    /// Protocol role.
    pub fn kind(&self) -> SourceKind {
        self.kind
    }
    /// Original tracker tier.
    pub fn tier(&self) -> u16 {
        self.tier
    }
    /// Opaque authenticated envelope, never suitable for diagnostics.
    pub fn ciphertext(&self) -> &[u8] {
        &self.ciphertext
    }
}

/// The order is part of the authenticated content.
///
/// ```
/// use ito_ports::sources::SealedSources;
/// fn inspect(set: &SealedSources) { let _ = set.entries(); }
/// ```
/// ```compile_fail
/// use ito_ports::sources::SealedSources;
/// fn inspect(set: &SealedSources) { let _ = set.entries(); }
/// fn erase(set: &mut SealedSources) { set.entries = Box::default(); }
/// ```
#[derive(Eq, PartialEq)]
pub struct SealedSources {
    binding: SourceBinding,
    tag: [u8; 32],
    entries: Box<[SealedEntry]>,
}

impl core::fmt::Debug for SealedSources {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SealedSources")
            .field("task", &self.binding.task)
            .field("count", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl SealedSources {
    /// An empty attachment would be ambiguous with plain file admission.
    pub fn new(binding: SourceBinding, tag: [u8; 32], entries: Vec<SealedEntry>) -> Option<Self> {
        (1..=MAX_SOURCES).contains(&entries.len()).then(|| Self {
            binding,
            tag,
            entries: entries.into_boxed_slice(),
        })
    }

    /// Stable owner of these envelopes.
    pub fn binding(&self) -> SourceBinding {
        self.binding
    }
    /// Keyed fingerprint used for admission replay.
    pub fn tag(&self) -> &[u8; 32] {
        &self.tag
    }
    /// Original order, independent of tracker scheduling.
    pub fn entries(&self) -> &[SealedEntry] {
        &self.entries
    }
    /// Recover associated data for the trusted client using a one-based ordinal.
    pub fn context(&self, ordinal: u16) -> Option<SourceContext> {
        let entry = self.entries.get(usize::from(ordinal.checked_sub(1)?))?;
        Some(SourceContext {
            binding: self.binding,
            ordinal,
            count: self.entries.len().try_into().ok()?,
            kind: entry.kind,
            tier: entry.tier,
            tag: self.tag,
        })
    }
}

impl SourceList {
    /// Produce the exact ordered contexts expected on cold reads. A partial
    /// set is never returned, even when a provider fails on the final item.
    pub fn seal_with(
        &self,
        binding: SourceBinding,
        tag: [u8; 32],
        mut protect: impl FnMut(SourceContext, &str) -> Result<Vec<u8>, SourceError>,
    ) -> Result<SealedSources, SourceError> {
        let count = u16::try_from(self.entries().len()).map_err(|_| SourceError::Limit)?;
        let mut entries = Vec::with_capacity(usize::from(count));
        for (ordinal, input) in (1..=count).zip(self.entries()) {
            let kind = input.kind();
            let tier = input.tier();
            let context = SourceContext {
                binding,
                count,
                ordinal,
                kind,
                tier,
                tag,
            };
            let ciphertext = protect(context, input.value())?;
            if ciphertext.len() > MAX_CIPHERTEXT_BYTES {
                return Err(SourceError::Limit);
            }
            let entry =
                SealedEntry::new(kind, tier, ciphertext).ok_or(SourceError::ProtectionFailed)?;
            entries.push(entry);
        }
        SealedSources::new(binding, tag, entries).ok_or(SourceError::ProtectionFailed)
    }
}
