//! Each child is opened under a live parent. The registration lock belongs
//! to the host alone. Ancestor locks survive in every outstanding lease.

use std::{
    ffi::{OsStr, OsString},
    fs::File,
    path::Path,
};

use ito_ports::store::StoreFailure;
use ito_winfs_sys::{handles, open};

use super::{
    StampKind, check_stamp_absent, create_child, directory, entry_exists, failure, identity,
    locks::LockDirectory,
    paths::{self, DrivePath},
    volume_id,
};
use crate::{Result, object::Object};

struct Step {
    parent: File,
    name: OsString,
    child: Object,
    _ancestor: Option<File>,
}

pub(crate) struct Lineage {
    steps: Vec<Step>,
    root: File,
    locks: LockDirectory,
    root_units: usize,
    sensitive: bool,
}

impl Lineage {
    pub(crate) fn share_parent(&self) -> Result<File> {
        self.locks.acquire(identity(&self.root)?, false)
    }

    pub(crate) fn check_target(&self, path: &str) -> Result<()> {
        paths::check_target(self.root_units, path)
    }

    pub(crate) fn payload_bytes(&self) -> usize {
        // The drive prefix counts against UTF-16 units only.
        ito_ports::files::MAX_PATH_BYTES
    }

    pub(crate) fn payload_units(&self) -> usize {
        // Reserve the separator after the registered drive path.
        (paths::MAX_UNITS - 1).saturating_sub(self.root_units)
    }

    pub(crate) fn check_lease(&self, name: &str) -> Result<()> {
        paths::check_length(self.root_units + 1 + name.encode_utf16().count())
    }

    pub(crate) fn case_sensitive(&self) -> bool {
        self.sensitive
    }
}

pub(crate) fn open_lineage(path: &Path, marker: &str) -> Result<Lineage> {
    traverse(path, marker, Leaf::Open)
}

pub(crate) fn create_lineage(path: &Path, marker: &str) -> Result<Lineage> {
    traverse(path, marker, Leaf::Create)
}

pub(crate) fn register_lineage(path: &Path, marker: &str) -> Result<Lineage> {
    traverse(path, marker, Leaf::Register)
}

enum Leaf {
    Open,
    Create,
    Register,
}

impl Leaf {
    fn resolve(&self, parent: &File, name: &OsStr) -> Result<File> {
        let create = match self {
            Self::Open => false,
            Self::Create => true,
            Self::Register => !open::entry_exists(parent, name).map_err(failure)?,
        };
        if create {
            // A cloud refusal must leave the requested name available.
            open::check_local_directory(parent).map_err(failure)?;
            return create_child(parent, name, open::Kind::CreateDirectory);
        }
        let root = directory(parent, name)?;
        open::check_local_directory(&root).map_err(failure)?;
        Ok(root)
    }
}

fn traverse(path: &Path, marker: &str, leaf: Leaf) -> Result<Lineage> {
    let path = DrivePath::parse(path)?;
    let root_units = path.with_child(marker)?;
    let mut parent = open::volume_root(path.drive()).map_err(failure)?;
    // Reject unsupported volumes before creating even the last component.
    volume_id(&parent)?;
    let locks = LockDirectory::open()?;
    let mut steps = Vec::with_capacity(path.names().len());
    for (index, &name) in path.names().iter().enumerate() {
        let last = index + 1 == path.names().len();
        let child = if last {
            leaf.resolve(&parent, name)?
        } else {
            directory(&parent, name)?
        };
        let object = identity(&child)?;
        let ancestor = if last {
            None
        } else {
            let lock = locks.acquire(object, false)?;
            if entry_exists(&child, marker)? {
                return Err(StoreFailure::Unauthorized);
            }
            check_stamp_absent(&child, StampKind::Root)?;
            Some(lock)
        };
        steps.push(Step {
            parent,
            name: name.to_owned(),
            child: object,
            _ancestor: ancestor,
        });
        parent = child;
    }
    let sensitive = handles::case_sensitive(&parent).map_err(failure)?;
    Ok(Lineage {
        steps,
        root: parent,
        locks,
        root_units,
        sensitive,
    })
}

pub(crate) fn registration(lineage: &Lineage) -> Result<File> {
    let object = identity(&lineage.root)?;
    let lock = lineage.locks.acquire(object, true)?;
    // Only a real lock conflict on a second open proves exclusion.
    lineage.locks.verify_conflict(object)?;
    Ok(lock)
}

pub(crate) fn verified_root(lineage: &Lineage) -> Result<&File> {
    for step in &lineage.steps {
        let current = directory(&step.parent, &step.name)?;
        if identity(&current)? != step.child {
            return Err(StoreFailure::Unauthorized);
        }
    }
    Ok(&lineage.root)
}

// Each step reads only one entry. Never open other users' files to get
// their numbers or pull another name after exhausting the search budget.
pub(crate) fn entries(
    parent: &File,
    limit: usize,
    mut visit: impl FnMut(&OsStr, u128) -> Result<bool>,
) -> Result<()> {
    if limit == 0 {
        return Ok(());
    }
    for entry in open::entries(parent).map_err(failure)?.take(limit) {
        let (name, inode) = entry.map_err(failure)?;
        if visit(&name, inode)? {
            break;
        }
    }
    Ok(())
}
