//! Keep one working directory open and one index per observed parent.
//! Stamped parents and exclusive creation remain the authority for writes.

use super::{Directory, File, Output, Reserved, Result, StoreFailure, identity, os};
use ito_ports::files::FileIdentity;
use std::collections::{HashMap, hash_map::Entry};

struct Parent {
    folder: File,
    token: FileIdentity,
    prefix: String,
    source: String,
    reserve: usize,
}

#[derive(Default)]
pub(in crate::container::saved) struct Batch {
    current: Option<Parent>,
    directories: HashMap<String, Directory>,
}

fn directory<'a>(
    directories: &'a mut HashMap<String, Directory>,
    prefix: &str,
    parent: &File,
) -> Result<&'a mut Directory> {
    Ok(match directories.entry(prefix.to_owned()) {
        Entry::Vacant(entry) => entry.insert(Directory::scan(parent)?),
        Entry::Occupied(entry) => entry.into_mut(),
    })
}

impl Batch {
    // The owner may reuse its own unoccupied spelling. Rechecking several
    // missing members in one folder shares the same collision index.
    pub(in crate::container::saved) fn replacement(
        &mut self,
        output: &Output<'_>,
        parent: &File,
        prefix: &str,
        leaf: &str,
        prior: &Reserved,
    ) -> Result<String> {
        let room = output.room(prefix, 0)?;
        directory(&mut self.directories, prefix, parent)?.pick(
            Some(parent),
            leaf,
            room,
            |candidate| candidate != leaf && prior.contains(prefix, candidate),
        )
    }

    // A collision can force a shorter leaf than the original. Retry with
    // room for a numbered suffix before creating any payload.
    pub(super) fn place(
        &mut self,
        output: &Output<'_>,
        top: Option<&str>,
        path: &str,
        prior: &Reserved,
        pending: bool,
    ) -> Result<(&File, FileIdentity, String, String)> {
        let (source, leaf) = path.rsplit_once('/').unwrap_or(("", path));
        let mut candidate = |minimum| {
            let reserve = leaf.len().clamp(minimum, 16) + 1;
            if self
                .current
                .as_ref()
                .is_none_or(|p| p.source != source || p.reserve != reserve)
            {
                self.current = Some(self.prepare(output, top, source, reserve, prior)?);
            }
            let parent = self.current.as_ref().ok_or(StoreFailure::InvalidPlan)?;
            let room = output.room(&parent.prefix, 0)?;
            let index = directory(&mut self.directories, &parent.prefix, &parent.folder)?;
            index.pick(
                (!pending).then_some(&parent.folder),
                leaf,
                room,
                |candidate| prior.contains(&parent.prefix, candidate),
            )
        };
        let name = match candidate(1) {
            Err(StoreFailure::OutOfRange) if top.is_some() => candidate(16)?,
            result => result?,
        };
        let parent = self.current.as_ref().ok_or(StoreFailure::InvalidPlan)?;
        let path = format!("{}{name}", parent.prefix);
        Ok((&parent.folder, parent.token, path, name))
    }

    fn prepare(
        &mut self,
        output: &Output<'_>,
        top: Option<&str>,
        source: &str,
        reserve: usize,
        prior: &Reserved,
    ) -> Result<Parent> {
        let root = output.anchor.downloads()?;
        let Some(top) = top else {
            return Ok(Parent {
                folder: os::reopen_directory(root)?,
                token: output.anchor.token(),
                prefix: String::new(),
                source: source.to_owned(),
                reserve,
            });
        };
        let mut parts = source.split('/');
        let title = parts.next().ok_or(StoreFailure::InvalidPlan)?;
        let mut parent = output.folder(root, top, Some(title))?;
        let mut prefix = format!("{top}/");
        // Discard excess ancestors before shortening the leaf extension.
        for part in parts {
            let Ok(room) = output.room(&prefix, reserve) else {
                break;
            };
            if !room.fits(part) {
                break;
            }
            let index = directory(&mut self.directories, &prefix, &parent)?;
            let existing = index.folder(part, room, |name| {
                match output.folder(&parent, name, Some(part)) {
                    Ok(dir) => Ok(Some(dir)),
                    Err(StoreFailure::Unauthorized) => Ok(None),
                    Err(error) => Err(error),
                }
            })?;
            let (next, child) = if let Some(verified) = existing {
                verified
            } else {
                let name = index.pick(Some(&parent), part, room, |candidate| {
                    prior.contains(&prefix, candidate)
                })?;
                let child = output.create_folder(&parent, &name, part)?;
                (name, child)
            };
            parent = child;
            prefix.push_str(&next);
            prefix.push('/');
        }
        let (verified, _, token) = output.parent(&format!("{prefix}_"))?;
        os::check_identity(&verified, identity(&parent)?)?;
        Ok(Parent {
            folder: parent,
            token,
            prefix,
            source: source.to_owned(),
            reserve,
        })
    }
}
