//! Use one persistent file per directory identity and separate bytes for
//! writer and drain exclusion. Never lock the volume root or file contents.

use std::fs::File;

use ito_ports::store::StoreFailure;
use ito_winfs_sys::{handles, open};

use super::{
    LeaseMode, OpenMode, check_private, create_child, directory, failure, identity, open_file,
    paths::DrivePath, volume_id,
};
use crate::{Result, object::Object};

const LEASE: u64 = 1 << 62;

fn lock(file: &File, offset: u64, mode: LeaseMode) -> Result<()> {
    let exclusive = match mode {
        LeaseMode::Shared => false,
        LeaseMode::Exclusive => true,
    };
    handles::lock(file, offset, exclusive).map_err(failure)
}

pub(crate) fn lock_lease(file: &File, mode: LeaseMode) -> Result<()> {
    lock(file, LEASE, mode)
}

pub(crate) fn lock_writer(_directory: &File, lease: &File, mode: LeaseMode) -> Result<()> {
    lock(lease, LEASE + 1, mode)
}

pub(crate) fn lock_member(file: &File) -> Result<()> {
    handles::lock(file, LEASE, false).map_err(failure)
}

pub(super) struct LockDirectory(File);

impl LockDirectory {
    pub(super) fn open() -> Result<Self> {
        Self::locate().map_err(|_| StoreFailure::Unavailable)
    }

    fn locate() -> Result<Self> {
        let local = handles::local_app_data().map_err(failure)?;
        let path = DrivePath::parse(&local)?;
        let mut parent = open::volume_root(path.drive()).map_err(failure)?;
        volume_id(&parent)?;
        for name in path.names() {
            parent = directory(&parent, name)?;
        }
        open::check_local_directory(&parent).map_err(failure)?;
        for name in ["Ito", "fs-locks"] {
            let next = private_child(&parent, name)?;
            check_private(&next, identity(&parent)?.device())?;
            parent = next;
        }
        Ok(Self(parent))
    }

    fn file(&self, object: Object) -> Result<File> {
        let name = format!("{:016x}-{:032x}.lock", object.device(), object.inode());
        // A competing process may win first creation. Reopen the winner
        // through the pinned directory and repeat every ownership check.
        if !open::entry_exists(&self.0, name.as_ref()).map_err(failure)? {
            match open::child(&self.0, name.as_ref(), open::Kind::CreateFile) {
                Ok(file) => check_private(&file, identity(&self.0)?.device())?,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(failure(error)),
            }
        }
        open_file(&self.0, &name, OpenMode::Read)
    }

    pub(super) fn acquire(&self, object: Object, exclusive: bool) -> Result<File> {
        let lock = self.file(object)?;
        handles::lock(&lock, 0, exclusive).map_err(failure)?;
        Ok(lock)
    }

    pub(super) fn verify_conflict(&self, object: Object) -> Result<()> {
        let probe = self.file(object).map_err(|_| StoreFailure::Unavailable)?;
        handles::verify_exclusion(&probe).map_err(|_| StoreFailure::Unavailable)
    }
}

fn private_child(parent: &File, name: &str) -> Result<File> {
    if !open::entry_exists(parent, name.as_ref()).map_err(failure)? {
        match create_child(parent, name.as_ref(), open::Kind::CreateDirectory) {
            Ok(child) => return Ok(child),
            Err(StoreFailure::Unauthorized) => {}
            Err(error) => return Err(error),
        }
    }
    directory(parent, name.as_ref())
}
