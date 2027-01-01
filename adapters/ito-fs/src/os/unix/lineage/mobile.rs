//! The app sandbox protects the path above the supplied private parent.
//! Pin that parent, then resolve the final component only relative to it.

use super::{
    File, Lineage, MAX_DIRECTORIES, Mode, OsStr, OsStrExt, Path, Result, SYSTEM, StampKind,
    StoreFailure, check_identity, check_private, check_stamp_absent, entry_exists, failure, fstat,
    identity, lock_error,
};
use crate::os::unix::ANCHOR;
use rustix::fs::{OFlags, open};

fn application(path: &Path) -> Result<File> {
    open(
        path,
        ANCHOR | OFlags::RDONLY | OFlags::DIRECTORY,
        Mode::empty(),
    )
    .map(File::from)
    .map_err(failure)
}

pub(super) fn traverse(
    path: &Path,
    marker: &str,
    open_leaf: impl Fn(&File, &OsStr) -> Result<File>,
) -> Result<Lineage> {
    let bytes = path.as_os_str().as_bytes();
    if bytes.len() >= SYSTEM || path.components().count() > MAX_DIRECTORIES + 1 {
        return Err(StoreFailure::OutOfRange);
    }
    let Some(relative) = bytes.strip_prefix(b"/") else {
        return Err(StoreFailure::Unauthorized);
    };
    if relative.contains(&0)
        || relative
            .split(|b| *b == b'/')
            .any(|name| matches!(name, b"" | b"." | b".."))
    {
        return Err(StoreFailure::Unauthorized);
    }
    let (Some(app), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(StoreFailure::Unauthorized);
    };
    if app.file_name().is_none() {
        return Err(StoreFailure::Unauthorized);
    }
    let parent = application(app)?;
    let device = identity(&parent)?.device();
    check_private(&parent, device)?;
    parent.try_lock_shared().map_err(lock_error)?;
    if entry_exists(&parent, marker)? {
        return Err(StoreFailure::Unauthorized);
    }
    check_stamp_absent(&parent, StampKind::Root)?;
    check_stamp_absent(&parent, StampKind::Artifact)?;
    let root = open_leaf(&parent, name)?;
    check_private(&root, device)?;
    let pinned = fstat(&root).map_err(failure)?;
    Ok(Lineage {
        app_parent: Some(app.to_owned()),
        path: vec![(parent, name.to_owned(), pinned)],
        root,
    })
}

pub(super) fn check_parent(lineage: &Lineage, app: &Path) -> Result<()> {
    let [(parent, _, _)] = lineage.path.as_slice() else {
        return Err(StoreFailure::Unauthorized);
    };
    let original = identity(parent)?;
    check_identity(&application(app)?, original)?;
    check_private(&lineage.root, original.device())
}
