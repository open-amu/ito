//! Prefer the first available portable spelling. Actual creation is
//! exclusive, even if another allocator has just made the same choice.

use super::{File, Result, StoreFailure, os};
use crate::manifest::collision_key;
use ito_ports::files::{MAX_COMPONENT_BYTES, device_name};
use unicode_normalization::UnicodeNormalization;

use std::collections::{BTreeSet, HashMap, HashSet};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
pub(super) struct Room {
    bytes: usize,
    units: usize,
}

impl Room {
    pub(super) fn new(prefix: &str, bytes: usize, units: usize, reserve: usize) -> Result<Self> {
        let bytes = bytes.saturating_sub(prefix.len()).saturating_sub(reserve);
        let units = units
            .saturating_sub(prefix.encode_utf16().count())
            .saturating_sub(reserve);
        if bytes == 0 || units == 0 {
            return Err(StoreFailure::OutOfRange);
        }
        Ok(Self {
            bytes: bytes.min(MAX_COMPONENT_BYTES),
            units,
        })
    }

    pub(super) fn fits(self, name: &str) -> bool {
        name.len() <= self.bytes && name.encode_utf16().count() <= self.units
    }

    fn fit(self, name: &str, suffix: &str) -> Result<String> {
        if suffix.len() >= self.bytes.min(self.units) {
            return Err(StoreFailure::OutOfRange);
        }
        let (stem, extension) = name
            .rfind('.')
            .map(|i| name.split_at(i))
            .filter(|(_, ext)| self.fits(&format!("_{suffix}{ext}")))
            .unwrap_or((name, ""));
        let tail = format!("{suffix}{extension}");
        let mut bytes = self.bytes.saturating_sub(tail.len());
        let mut units = self.units.saturating_sub(tail.encode_utf16().count());
        let mut stem: String = stem
            .chars()
            .take_while(|c| {
                let Some(left) = bytes.checked_sub(c.len_utf8()) else {
                    return false;
                };
                let Some(wide) = units.checked_sub(c.len_utf16()) else {
                    return false;
                };
                bytes = left;
                units = wide;
                true
            })
            .collect();
        loop {
            let head = if tail.is_empty() {
                stem.trim_end_matches(['.', ' '])
            } else {
                &stem
            };
            let mut candidate = format!("{head}{tail}");
            if head.is_empty()
                || device_name(&candidate)
                || collision_key(&candidate).is_err()
                || device_name(&fold(&candidate))
            {
                candidate.insert(0, '_');
            }
            if self.fits(&candidate) {
                return Ok(candidate);
            }
            stem.pop().ok_or(StoreFailure::OutOfRange)?;
        }
    }
}

pub(super) fn fold(name: &str) -> String {
    name.nfd()
        .flat_map(char::to_lowercase)
        .nfd()
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .nfd()
        .collect()
}

fn suffix(stem: &str) -> Option<usize> {
    let (_, digits) = stem.strip_suffix(')')?.rsplit_once('(')?;
    let index = digits.parse().ok()?;
    (index > 0).then_some(index)
}

pub(super) fn available(parent: &File, original: &str, room: Room) -> Result<String> {
    Directory::scan(parent)?.pick(Some(parent), original, room, |_| false)
}

// Snapshot each parent once. Include reserved spellings even when there is
// no on-disk entry yet. This is a naming aid only, never open authority.
#[derive(Default)]
pub(super) struct Directory {
    names: HashSet<String>,
    suffixes: BTreeSet<usize>,
    next: HashMap<String, usize>,
}

impl Directory {
    pub(super) fn scan(parent: &File) -> Result<Self> {
        let mut index = Self::default();
        os::entries(parent, usize::MAX, |entry, _| {
            if let Some(name) = entry.to_str() {
                index.claim(name);
            }
            Ok(false)
        })?;
        Ok(index)
    }

    fn claim(&mut self, name: &str) {
        let key = fold(name);
        self.suffixes.extend(suffix(&key));
        self.suffixes
            .extend(key.rsplit_once('.').and_then(|(stem, _)| suffix(stem)));
        self.names.insert(key);
    }

    // A stamped earlier folder wins even if a lower suffix is now free.
    // Numbered entries can be unrelated, so recompute the candidate.
    pub(super) fn folder(
        &self,
        original: &str,
        room: Room,
        mut reuse: impl FnMut(&str) -> Result<Option<File>>,
    ) -> Result<Option<(String, File)>> {
        for index in std::iter::once(0).chain(self.suffixes.iter().copied()) {
            let name = if index == 0 {
                room.fit(original, "")?
            } else {
                let Ok(name) = room.fit(original, &format!("({index})")) else {
                    continue;
                };
                name
            };
            if self.names.contains(&fold(&name))
                && let Some(folder) = reuse(&name)?
            {
                return Ok(Some((name, folder)));
            }
        }
        Ok(None)
    }

    pub(super) fn pick(
        &mut self,
        parent: Option<&File>,
        original: &str,
        room: Room,
        reserved: impl Fn(&str) -> bool,
    ) -> Result<String> {
        let start = self.next.get(original).copied().unwrap_or_default();
        for index in start..usize::MAX {
            let candidate = if index == 0 {
                room.fit(original, "")?
            } else {
                room.fit(original, &format!("({index})"))?
            };
            if self.names.contains(&fold(&candidate)) || reserved(&candidate) {
                continue;
            }
            if let Some(parent) = parent
                && os::entry_exists(parent, &candidate)?
            {
                continue;
            }
            self.claim(&candidate);
            if index > 0 {
                self.next.insert(original.to_owned(), index + 1);
            }
            return Ok(candidate);
        }
        Err(StoreFailure::QuotaExceeded)
    }
}
