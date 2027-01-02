//! A private replacement inherits one HTTPS origin. Any change to an
//! authenticated batch requires a new ordered tag and fresh envelopes.

use super::{
    INVALID, KeySlot, Mac, SealedSources, SourceBinding, SourceContext, SourceError, Vault,
    envelope,
};
use ito_domain::SourcePrivacy;
use ito_ports::{
    network::TrackerError,
    sources::{MAX_SOURCES, SealedEntry, SourceKind},
};
use std::{fmt, num::NonZeroU16};
use zeroize::Zeroizing;

/// One change to the effective initial source batch. The URL stays borrowed
/// only for this operation. Never log it or retain it for a retry.
#[derive(Clone, Copy)]
pub enum TrackerEdit<'a> {
    /// Append one public tracker at tier zero. Exact duplicates keep their slot.
    Add(&'a str),
    /// Change the address of one tracker without moving it to another tier.
    Replace {
        /// One-based position in the entire authenticated source batch.
        ordinal: NonZeroU16,
        /// New address, including any site-supplied credentials.
        url: &'a str,
    },
    /// Delete one public tracker. Subsequent ordinals move down by one.
    Remove(NonZeroU16),
}

impl fmt::Debug for TrackerEdit<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Add(_) => "Add(..)",
            Self::Replace { .. } => "Replace { .. }",
            Self::Remove(_) => "Remove(..)",
        })
    }
}

// At most MAX_SOURCES validated inputs, erased even on early error.
struct Slot {
    kind: SourceKind,
    tier: u16,
    value: Zeroizing<String>,
}

impl Slot {
    fn tracker(&self, url: &str) -> bool {
        self.kind == SourceKind::Tracker && self.value.as_str() == url
    }
}

fn check_address(url: &str, private: Option<&str>) -> Result<(), SourceError> {
    ito_tracker::check_tracker_edit(url, private).map_err(|error| match error {
        TrackerError::Limit => SourceError::Limit,
        _ => SourceError::Invalid,
    })
}

impl TrackerEdit<'_> {
    fn apply(self, slots: &mut Vec<Slot>, privacy: SourcePrivacy) -> Result<bool, SourceError> {
        let tracker_index = |ordinal: NonZeroU16| {
            let index = usize::from(ordinal.get() - 1);
            slots
                .get(index)
                .filter(|slot| slot.kind == SourceKind::Tracker)
                .map(|_| index)
                .ok_or(SourceError::Invalid)
        };
        match (privacy, self) {
            (SourcePrivacy::Public, Self::Add(url)) => {
                if slots.iter().any(|slot| slot.tracker(url)) {
                    return Ok(false);
                }
                if slots.len() >= MAX_SOURCES {
                    return Err(SourceError::Limit);
                }
                check_address(url, None)?;
                slots.push(Slot {
                    kind: SourceKind::Tracker,
                    tier: 0,
                    value: Zeroizing::new(url.to_owned()),
                });
            }
            (SourcePrivacy::Public, Self::Remove(ordinal)) => {
                slots.remove(tracker_index(ordinal)?);
            }
            (SourcePrivacy::Public | SourcePrivacy::Private, Self::Replace { ordinal, url }) => {
                let index = tracker_index(ordinal)?;
                let current = &slots[index];
                let private = (privacy == SourcePrivacy::Private).then_some(current.value.as_str());
                check_address(url, private)?;
                if current.tracker(url) {
                    return Ok(false);
                }
                if slots.iter().any(|slot| slot.tracker(url)) {
                    return Err(SourceError::Invalid);
                }
                slots[index].value = Zeroizing::new(url.to_owned());
            }
            _ => return Err(SourceError::Invalid),
        }
        Ok(true)
    }
}

fn unchanged(current: &SealedSources) -> Result<SealedSources, SourceError> {
    let entries = current
        .entries()
        .iter()
        .map(|entry| {
            SealedEntry::new(entry.kind(), entry.tier(), entry.ciphertext().to_vec()).ok_or(INVALID)
        })
        .collect::<Result<_, _>>()?;
    SealedSources::new(current.binding(), *current.tag(), entries).ok_or(INVALID)
}

impl Vault<'_> {
    /// Authenticate and edit the current initial batch. A successful `None`
    /// means explicit deletion of the last source. Keep the admission tag
    /// separate. The host must establish privacy and check private issuance
    /// before publication. Neither an edit nor matching origins grants a send.
    pub fn edit_trackers(
        &self,
        binding: SourceBinding,
        current: Option<&SealedSources>,
        privacy: SourcePrivacy,
        edit: TrackerEdit<'_>,
    ) -> Result<Option<SealedSources>, SourceError> {
        self.owner(binding)?;
        let version = self.write_version()?;
        let mut slots = Vec::with_capacity(MAX_SOURCES);
        let verified = if let Some(batch) = current {
            if batch.binding() != binding {
                return Err(INVALID);
            }
            Some(self.authenticated(batch, None, |context, text, _| {
                slots.push(Slot {
                    kind: context.kind,
                    tier: context.tier,
                    value: Zeroizing::new(text.to_owned()),
                });
            })?)
        } else {
            None
        };
        if !edit.apply(&mut slots, privacy)? {
            return unchanged(current.ok_or(INVALID)?).map(Some);
        }
        if slots.is_empty() {
            return Ok(None);
        }
        let count = u16::try_from(slots.len()).map_err(|_| SourceError::Limit)?;
        let (mut mac, active) = match verified {
            Some((mac, old, key)) => (mac, (old == version).then_some(key)),
            None => (Self::replay(self.replay_key(binding)?, binding, None), None),
        };
        let mut contexts = Vec::with_capacity(slots.len());
        for (ordinal, slot) in (1..=count).zip(&slots) {
            let context = SourceContext {
                binding,
                count,
                ordinal,
                kind: slot.kind,
                tier: slot.tier,
                tag: [0; 32],
            };
            context.authenticate_value(&slot.value, |part| mac.update(part))?;
            contexts.push(context);
        }
        let tag = mac.finalize().into_bytes().into();
        let key = match active {
            Some(key) => key,
            None => self
                .store
                .load(self.profile, KeySlot::Encryption(version))?,
        };
        let mut entries = Vec::with_capacity(slots.len());
        for (mut context, slot) in contexts.into_iter().zip(slots) {
            context.tag = tag;
            let bytes = envelope::seal(context, &slot.value, version, &key)?;
            entries.push(SealedEntry::new(slot.kind, slot.tier, bytes).ok_or(INVALID)?);
        }
        SealedSources::new(binding, tag, entries)
            .map(Some)
            .ok_or(INVALID)
    }
}
