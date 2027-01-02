//! Match borrowed names to native slots before decoding. Hybrid v1 lists
//! may move or rename empty files, so only the v2 tree describes those slots.

use super::Metainfo;
use crate::sources::{field, layout::file_id, names::clean};
use ito_lt_sys::{Bencode, TorrentFile};
use ito_ports::{
    files::MAX_DEPTH,
    sources::{
        FileName,
        SourceError::{self, Invalid},
        TorrentNames,
    },
};

pub(super) fn names(meta: &Metainfo) -> Result<TorrentNames, SourceError> {
    let root = Bencode::parse(meta.bytes.bytes()).map_err(|_| Invalid)?;
    let encoding = field(root, b"encoding").and_then(Bencode::bytes);
    let info = field(root, b"info").ok_or(Invalid)?;
    let alias = field(info, b"name.utf-8").and_then(Bencode::bytes);
    let title = alias
        .filter(|value| str::from_utf8(value).is_ok())
        .or_else(|| field(info, b"name").and_then(Bencode::bytes))
        .or(alias)
        .ok_or(Invalid)?;
    let paths = if meta.v2_roots.is_empty() {
        v1_paths(info, &meta.files)?
    } else {
        tree_paths(info, meta)?
    };
    let multi_file = !paths.is_empty() || meta.files.iter().all(|file| file.padding);
    let (title, mut paths) = clean(encoding, title, &paths)?;
    if !multi_file {
        paths.push(title.clone());
    }
    let mut paths = paths.into_iter();
    let mut files = Vec::with_capacity(paths.len());
    for (slot, file) in meta.files.iter().enumerate() {
        if !file.padding {
            files.push(FileName {
                file_id: file_id(slot)?,
                path: paths.next().ok_or(Invalid)?,
                bytes: file.bytes,
            });
        }
    }
    if paths.next().is_some() {
        return Err(Invalid);
    }
    TorrentNames::new(title, multi_file, files)
}

fn tree_paths<'a>(info: Bencode<'a>, meta: &Metainfo) -> Result<Vec<Vec<&'a [u8]>>, SourceError> {
    let tree = field(info, b"file tree").ok_or(Invalid)?;
    let mut slots = meta
        .files
        .iter()
        .zip(&meta.v2_roots)
        .filter(|(file, _)| !file.padding);
    let mut paths = Vec::new();
    visit(tree, &mut Vec::new(), &mut |path, entry| {
        if is_link(entry) {
            return Ok(());
        }
        let (file, digest) = slots.next().ok_or(Invalid)?;
        check_length(entry, file)?;
        if file.bytes != 0
            && field(entry, b"pieces root").and_then(Bencode::bytes) != Some(digest.as_slice())
        {
            return Err(Invalid);
        }
        paths.push(bounded(path.iter().copied().map(Some)).ok_or(Invalid)?);
        Ok(())
    })?;
    if slots.next().is_some() {
        return Err(Invalid);
    }
    // A single top-level leaf without a v1 file list is the only
    // single-file tree, even if libtorrent also supplied a tail pad.
    if paths.len() == 1
        && paths[0].len() == 1
        && field(info, b"files").and_then(Bencode::list).is_none()
        && tree.dictionary().ok_or(Invalid)?.nth(1).is_none()
    {
        paths.clear();
    }
    Ok(paths)
}

fn v1_paths<'a>(
    info: Bencode<'a>,
    slots: &[TorrentFile],
) -> Result<Vec<Vec<&'a [u8]>>, SourceError> {
    let Some(mut entries) = field(info, b"files").and_then(Bencode::list) else {
        check_length(info, slots.first().ok_or(Invalid)?)?;
        return Ok(Vec::new());
    };
    let mut paths = Vec::new();
    for file in slots {
        let entry = entries.next().ok_or(Invalid)?;
        if is_link(entry) {
            if !file.padding || file.bytes != 0 {
                return Err(Invalid);
            }
            continue;
        }
        check_length(entry, file)?;
        if !file.padding {
            paths.push(v1_path(entry).ok_or(Invalid)?);
        }
    }
    if entries.next().is_some() {
        return Err(Invalid);
    }
    Ok(paths)
}

fn is_link(entry: Bencode<'_>) -> bool {
    field(entry, b"attr")
        .and_then(Bencode::bytes)
        .is_some_and(|flags| flags.contains(&b'l'))
}

fn check_length(entry: Bencode<'_>, file: &TorrentFile) -> Result<(), SourceError> {
    let length = field(entry, b"length")
        .and_then(Bencode::integer)
        .ok_or(Invalid)?;
    if u64::try_from(length).ok() != Some(file.bytes) {
        return Err(Invalid);
    }
    Ok(())
}

fn v1_path(entry: Bencode<'_>) -> Option<Vec<&[u8]>> {
    let alias = field(entry, b"path.utf-8");
    let preferred = alias.and_then(|value| {
        bounded(
            value
                .list()?
                .map(|part| part.bytes().filter(|text| str::from_utf8(text).is_ok())),
        )
    });
    preferred
        .or_else(|| bounded(field(entry, b"path")?.list()?.map(Bencode::bytes)))
        .or_else(|| bounded(alias?.list()?.map(Bencode::bytes)))
}

// Keep the final component after truncating directories. A legacy path
// overshadowed by path.utf-8 may exceed the native directory depth limit.
fn bounded<'a>(parts: impl Iterator<Item = Option<&'a [u8]>>) -> Option<Vec<&'a [u8]>> {
    let mut path = Vec::new();
    for part in parts {
        if path.len() == MAX_DEPTH - 1 {
            path.pop();
        }
        path.push(part?);
    }
    (!path.is_empty()).then_some(path)
}

// Both bencode and the native tree parser already bounded nesting depth.
fn visit<'a>(
    tree: Bencode<'a>,
    path: &mut Vec<&'a [u8]>,
    leaf: &mut impl FnMut(&[&'a [u8]], Bencode<'a>) -> Result<(), SourceError>,
) -> Result<(), SourceError> {
    for (key, child) in tree.dictionary().ok_or(Invalid)? {
        if key.is_empty() {
            leaf(path, child)?;
        } else {
            path.push(key);
            visit(child, path, leaf)?;
            path.pop();
        }
    }
    Ok(())
}
