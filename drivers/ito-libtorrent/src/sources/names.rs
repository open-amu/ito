//! Keep the same portable names on every host, independent of the native path spelling.

mod component;
mod encoding;
#[cfg(test)]
mod tests;

use component::{collision_key, decode, fit, key};
use encoding_rs::Encoding;
use ito_ports::files::{MAX_COMPONENT_BYTES, MAX_DEPTH, MAX_PATH_BYTES};
use ito_ports::sources::SourceError;
use std::{
    collections::{HashMap, HashSet},
    ptr,
};

pub(super) fn canonical_encoding(label: &[u8]) -> Option<&'static str> {
    Encoding::for_label_no_replacement(label).map(Encoding::name)
}

// Payload order is the tie breaker. A single file uses the title directly.
// Multi-file paths omit the common title but reserve its space on disk.
pub(super) fn clean(
    label: Option<&[u8]>,
    title: &[u8],
    paths: &[Vec<&[u8]>],
) -> Result<(String, Vec<String>), SourceError> {
    let encoding = encoding::select(label, title, paths);
    let title = fit(&decode(title, encoding, 1), "", MAX_COMPONENT_BYTES);
    let limit = MAX_PATH_BYTES
        .checked_sub(title.len())
        .and_then(|n| n.checked_sub(1))
        .ok_or(SourceError::Limit)?;
    // Work in native order at each depth so the active directory index has
    // at most one entry per slot. Decode each leaf once, regardless of depth.
    let mut names = vec![String::new(); paths.len()];
    // At worst a sibling needs "_" and the highest numbered suffix.
    let minimum = match paths.len().saturating_sub(1) {
        0 => 1,
        siblings => (siblings.ilog10() as usize)
            .checked_add(4)
            .ok_or(SourceError::Limit)?,
    };
    let mut pending = Vec::with_capacity(paths.len());
    for ((number, path), output) in (1..).zip(paths).zip(&mut names) {
        let (file, parents) = path
            .split_last()
            .map_or((&[][..], &[][..]), |(&file, parents)| (file, parents));
        let leaf = decode(file, encoding, number);
        let reserve = component::leaf_width(&leaf, minimum).ok_or(SourceError::Limit)?;
        pending.push(Pending {
            number,
            parents: &parents[..parents.len().min(MAX_DEPTH - 2)],
            parent: 0,
            leaf,
            reserve,
            output,
        });
    }
    let mut next = Vec::new();
    while !pending.is_empty() {
        let mut level = Level::default();
        for mut path in pending.drain(..) {
            let available = limit
                .checked_sub(path.output.len())
                .ok_or(SourceError::Limit)?;
            let room = available.saturating_sub(path.reserve).saturating_sub(1);
            if room >= minimum
                && let Some((&part, rest)) = path.parents.split_first()
            {
                let child = level.directory(
                    path.parent,
                    part,
                    encoding,
                    path.number,
                    room.min(MAX_COMPONENT_BYTES),
                )?;
                let name = &level.directories[child];
                if name.len() <= room {
                    path.output.push_str(name);
                    path.output.push('/');
                    path.parent = child;
                    path.parents = rest;
                    next.push(path);
                    continue;
                }
            }
            let leaf =
                level.reserve(path.parent, &path.leaf, available.min(MAX_COMPONENT_BYTES))?;
            path.output.push_str(&leaf);
            path.output.shrink_to_fit();
        }
        std::mem::swap(&mut pending, &mut next);
    }
    Ok((title, names))
}

struct Pending<'a> {
    number: usize,
    parents: &'a [&'a [u8]],
    parent: usize,
    leaf: String,
    reserve: usize,
    output: &'a mut String,
}

// Directories and files share one namespace. Parent numbers address the
// previous level and are never reused within the same collision check.
#[derive(Default)]
struct Level<'a> {
    children: HashMap<(usize, &'a [u8]), usize>,
    shared: HashMap<(usize, *const [u8]), usize>,
    directories: Vec<String>,
    used: HashSet<(usize, String)>,
    next: HashMap<(usize, String), usize>,
}

impl<'a> Level<'a> {
    fn directory(
        &mut self,
        parent: usize,
        raw: &'a [u8],
        encoding: &'static Encoding,
        number: usize,
        limit: usize,
    ) -> Result<usize, SourceError> {
        // A v2 tree can have one very long ancestor shared by all files.
        // Hash that field once. Separate v1 fields still compare by bytes.
        let field = (parent, ptr::from_ref(raw));
        if let Some(&child) = self.shared.get(&field) {
            return Ok(child);
        }
        let child = if let Some(&child) = self.children.get(&(parent, raw)) {
            child
        } else {
            let name = self.reserve(parent, &decode(raw, encoding, number), limit)?;
            let child = self.directories.len();
            self.directories.push(name);
            self.children.insert((parent, raw), child);
            child
        };
        if raw.len() > MAX_COMPONENT_BYTES {
            self.shared.insert(field, child);
        }
        Ok(child)
    }

    fn insert(&mut self, parent: usize, name: &str) -> bool {
        if name.is_ascii() {
            return self.used.insert((parent, name.to_ascii_lowercase()));
        }
        let lower = (parent, key(name));
        let folded = (parent, collision_key(name));
        // Some capitals only expand after their first lowercase mapping
        // (capital sharp S, for example). Group those variants as well.
        let series = (parent, collision_key(&lower.1));
        if self.used.contains(&lower) || self.used.contains(&folded) || self.used.contains(&series)
        {
            return false;
        }
        self.used.insert(lower);
        self.used.insert(folded);
        self.used.insert(series);
        true
    }

    fn reserve(&mut self, parent: usize, name: &str, limit: usize) -> Result<String, SourceError> {
        let plain = fit(name, "", limit);
        if self.insert(parent, &plain) {
            return Ok(plain);
        }
        // New suffix widths can merge previously distinct prefixes. Share
        // the first untried number for each shortened spelling and width.
        let mut first = 1usize;
        // Each failed distinct suffix consumes an occupied spelling.
        // At least one of the first used.len() + 1 suffixes must fit.
        let last = self.used.len().checked_add(1).ok_or(SourceError::Limit)?;
        while first <= last {
            let plain = fit(name, &format!("({first})"), limit);
            let series = (parent, collision_key(&key(&plain)));
            let start = self.next.get(&series).copied().unwrap_or(first);
            let end = first
                .checked_mul(10)
                .ok_or(SourceError::Limit)?
                .min(last.checked_add(1).ok_or(SourceError::Limit)?);
            for number in start..end {
                let candidate = fit(name, &format!("({number})"), limit);
                if self.insert(parent, &candidate) {
                    self.next
                        .insert(series, number.checked_add(1).ok_or(SourceError::Limit)?);
                    return Ok(candidate);
                }
            }
            self.next.insert(series, end);
            first = end;
        }
        Err(SourceError::Limit)
    }
}
