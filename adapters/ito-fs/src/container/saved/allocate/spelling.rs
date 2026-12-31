//! Prefer the first available portable spelling. Actual creation is
//! exclusive, even if another allocator has just made the same choice.

use super::{File, Result, StoreFailure, os};
use crate::manifest::collision_key;
use ito_ports::files::{MAX_COMPONENT_BYTES, MAX_PATH_BYTES, MAX_SLOTS, device_name};
use unicode_normalization::UnicodeNormalization;

const ENTRIES: usize = 2 * MAX_SLOTS;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
pub(super) struct Room {
    bytes: usize,
    units: usize,
}

impl Room {
    pub(super) fn new(prefix: &str, units: usize, reserve: usize) -> Result<Self> {
        let bytes = MAX_PATH_BYTES
            .saturating_sub(prefix.len())
            .saturating_sub(reserve);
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

fn fold(name: &str) -> String {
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
    (1..=ENTRIES).contains(&index).then_some(index)
}

pub(super) fn available(parent: &File, original: &str, room: Room) -> Result<String> {
    choose(parent, original, room, |_| false, |_| Ok(None)).map(|(name, _)| name)
}

// One scan and one byte per possible suffix, independent of name length.
// A verified earlier folder wins even if an occupied lower number is now free.
pub(super) fn choose(
    parent: &File,
    original: &str,
    room: Room,
    reserved: impl Fn(&str) -> bool,
    mut reuse: impl FnMut(&str) -> Result<Option<File>>,
) -> Result<(String, Option<File>)> {
    let plain = room.fit(original, "")?;
    let key = fold(&plain);
    let mut used = vec![false; ENTRIES + 1];
    let mut left = ENTRIES;
    let mut prior: Option<(usize, String, File)> = None;
    os::entries(parent, ENTRIES + 1, |entry, _| {
        left = left.checked_sub(1).ok_or(StoreFailure::QuotaExceeded)?;
        let Some(name) = entry.to_str() else {
            return Ok(false);
        };
        let observed = fold(name);
        // A suffix sits immediately before the final extension, or at
        // the end if the extension no longer fits. Recompute the candidate
        // to distinguish a real collision from unrelated numbered entries.
        let indices = [
            (observed == key).then_some(0),
            suffix(&observed),
            observed.rsplit_once('.').and_then(|(head, _)| suffix(head)),
        ];
        for index in indices.into_iter().flatten() {
            let candidate = if index == 0 {
                plain.clone()
            } else {
                let Ok(candidate) = room.fit(original, &format!("({index})")) else {
                    continue;
                };
                if fold(&candidate) != observed {
                    continue;
                }
                candidate
            };
            used[index] = true;
            if prior.as_ref().is_none_or(|(n, _, _)| index < *n)
                && let Some(folder) = reuse(&candidate)?
            {
                prior = Some((index, candidate, folder));
                return Ok(index == 0);
            }
            break;
        }
        Ok(false)
    })?;
    if let Some((_, name, folder)) = prior {
        return Ok((name, Some(folder)));
    }
    for (index, occupied) in used.into_iter().enumerate() {
        if occupied {
            continue;
        }
        let candidate = if index == 0 {
            plain.clone()
        } else {
            room.fit(original, &format!("({index})"))?
        };
        if !reserved(&candidate) && !os::entry_exists(parent, &candidate)? {
            return Ok((candidate, None));
        }
    }
    Err(StoreFailure::QuotaExceeded)
}
