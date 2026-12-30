//! Each child is opened under a live parent. The registration lock belongs
//! to the host alone. Ancestor locks survive in every outstanding lease.

use std::{ffi::OsString, fs::File, path::Path};

use ito_ports::store::StoreFailure;
use ito_winfs_sys::{handles, open};

use super::{
    create_child, directory, entry_exists, failure, identity,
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
    pub(crate) fn check_target(&self, path: &str) -> Result<()> {
        paths::check_target(self.root_units, path)
    }

    pub(crate) fn check_lease(&self, name: &str) -> Result<()> {
        paths::check_length(self.root_units + 1 + name.encode_utf16().count())
    }

    pub(crate) fn case_sensitive(&self) -> bool {
        self.sensitive
    }
}

pub(crate) fn open_lineage(path: &Path, marker: &str) -> Result<Lineage> {
    traverse(path, marker, false)
}

pub(crate) fn create_lineage(path: &Path, marker: &str) -> Result<Lineage> {
    traverse(path, marker, true)
}

fn traverse(path: &Path, marker: &str, create: bool) -> Result<Lineage> {
    let path = DrivePath::parse(path)?;
    let root_units = path.with_child(marker)?;
    let mut parent = open::volume_root(path.drive()).map_err(failure)?;
    // Reject unsupported volumes before creating even the last component.
    volume_id(&parent)?;
    let locks = LockDirectory::open()?;
    let mut steps = Vec::with_capacity(path.names().len());
    for (index, &name) in path.names().iter().enumerate() {
        let last = index + 1 == path.names().len();
        let child = if last && create {
            // A refusal must leave the requested name available for retry.
            open::check_local_directory(&parent).map_err(failure)?;
            create_child(&parent, name)?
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
    if !create {
        open::check_local_directory(&parent).map_err(failure)?;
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
