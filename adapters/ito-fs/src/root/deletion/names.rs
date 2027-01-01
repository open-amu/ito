//! Recover only the exact allocated spelling, one verified parent at a
//! time. A matching inode under another name can only prevent removal.

#[cfg(test)]
mod tests;

use super::{Anchor, DeletionMember, File, Manifest, Result, Sites, Stamp, StoreFailure, os};
use ito_ports::files::{FileIdentity, FileKind, MAX_DEPTH, MAX_SLOTS, SavedFile};
use sha2::{Digest, Sha256};

// Allow a full allocation plus the root's marker and private directory.
// An incomplete scan cannot prove absence or an unambiguous spelling.
const LIMIT: usize = MAX_SLOTS + 2;

fn scan(parent: &File, mut check: impl FnMut(Option<&str>, u128) -> Result<()>) -> Result<()> {
    let mut left = LIMIT;
    os::entries(parent, LIMIT + 1, |name, inode| {
        left = left.checked_sub(1).ok_or(StoreFailure::Unauthorized)?;
        check(name.to_str(), inode)?;
        Ok(false)
    })
}

pub(super) fn present(parent: &File, wanted: &str, object: Option<u128>) -> Result<bool> {
    let mut found = false;
    scan(parent, |name, inode| {
        if let Some(name) = name
            && name.eq_ignore_ascii_case(wanted)
        {
            if found || name != wanted {
                return Err(StoreFailure::Unauthorized);
            }
            found = true;
        } else if object == Some(inode) {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(())
    })?;
    Ok(found)
}

fn spelling(parent: &File, key: &[u8; 32], object: Option<u128>) -> Result<Option<String>> {
    let mut found = None;
    scan(parent, |name, inode| {
        let matches = name.filter(|s| &<[u8; 32]>::from(Sha256::digest(s.as_bytes())) == key);
        if let Some(name) = matches {
            if found.is_some() || object.is_some_and(|expected| inode != expected) {
                return Err(StoreFailure::Unauthorized);
            }
            SavedFile::check_path(name).map_err(|_| StoreFailure::Unauthorized)?;
            found = Some(name.to_owned());
        } else if object == Some(inode) {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(())
    })?;
    Ok(found)
}

fn folder(
    anchor: &Anchor,
    base: &Manifest,
    folders: &[[u8; 32]],
    expected: FileIdentity,
) -> Result<File> {
    if folders.len() >= MAX_DEPTH {
        return Err(StoreFailure::OutOfRange);
    }
    let mut parent = os::reopen_directory(anchor.downloads()?)?;
    let mut token = base.root;
    for part in folders {
        let name = spelling(&parent, part, None)?.ok_or(StoreFailure::Unauthorized)?;
        let child = os::directory(&parent, name.as_ref())?;
        let object = os::identity(&parent)?;
        os::check_private(&child, object.device())?;
        token =
            Stamp::folder(base.root, &base.name(), object.inode()).verify_folder(&child, None)?;
        parent = child;
    }
    if token != expected {
        return Err(StoreFailure::Unauthorized);
    }
    Ok(parent)
}

// The private slot also binds the exact consented spelling. Every
// component digest has fixed width, with the leaf always last.
fn slot(token: FileIdentity, member: &DeletionMember) -> String {
    let mut hash = Sha256::new();
    match member {
        DeletionMember::Payload { folders, leaf, .. } => {
            hash.update(b"ito-delete-payload-v1");
            hash.update(token.get().to_be_bytes());
            for part in folders {
                hash.update(part);
            }
            hash.update(leaf);
        }
        DeletionMember::Internal { .. } => {
            hash.update(b"ito-delete-internal-v1");
            hash.update(token.get().to_be_bytes());
        }
    }
    format!(".ito-delete-{:.32}", format!("{:x}", hash.finalize()))
}

fn check_slot(available: usize, name: &str, isolated: &str) -> Result<()> {
    // The original and lease can fit without their longer private slot.
    // This one member conflicts. Never retry by unlinking the original.
    let path = format!("{}/{name}/{isolated}", crate::root::owner::INTERNAL);
    if path.encode_utf16().count() > available {
        return Err(StoreFailure::Unauthorized);
    }
    Ok(())
}

impl Sites {
    pub(super) fn resolve(
        anchor: &Anchor,
        base: &Manifest,
        member: &DeletionMember,
    ) -> Result<Self> {
        anchor.downloads()?;
        let root = anchor.verified_root()?;
        let name = base.name();
        if !os::entry_exists(root, &name)? {
            return Err(StoreFailure::Unauthorized);
        }
        let container = os::directory(root, name.as_ref())?;
        os::check_private(&container, os::identity(root)?.device())?;
        Stamp::container(base.root, &name).verify(&container)?;
        let (parent, original, stamp, token, inode) = match member {
            DeletionMember::Payload {
                file,
                claim,
                identity,
                parent,
                inode,
                folders,
                leaf,
            } => {
                let dir = folder(anchor, base, folders, *parent)?;
                let original = spelling(&dir, leaf, Some(*inode))?;
                let stamp = Stamp::saved(
                    base.root,
                    &name,
                    os::identity(&dir)?.inode(),
                    *file,
                    *claim,
                    *identity,
                );
                (dir, original, stamp, *identity, Some(*inode))
            }
            DeletionMember::Internal { index } => {
                let item = base
                    .artifacts
                    .get(*index)
                    .ok_or(StoreFailure::InvalidPlan)?;
                let target = &item.target;
                if !matches!(
                    (target.kind, target.path.as_str()),
                    (FileKind::Boundary, "edge") | (FileKind::Control, "checkpoint")
                ) {
                    return Err(StoreFailure::InvalidPlan);
                }
                let original =
                    present(&container, &target.path, None)?.then(|| target.path.clone());
                let stamp = Stamp::artifact(&name, base.artifacts.len(), *index, item);
                (
                    os::reopen_directory(&container)?,
                    original,
                    stamp,
                    item.identity,
                    None,
                )
            }
        };
        let isolated = slot(token, member);
        check_slot(anchor.payload_units(), &name, &isolated)?;
        Ok(Self {
            parent,
            original,
            container,
            isolated,
            stamp,
            inode,
        })
    }
}
