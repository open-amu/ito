//! A temporary parent can belong to Administrators on Windows. Create each
//! tested root with the same explicit owner and protected ACL as a new root.

use std::{io, path::Path};

use ito_fs::Root;
use ito_ports::store::ProfileId;
use tempfile::TempDir;

/// An empty, private directory whose lifetime is independent of registration.
#[cfg(unix)]
pub type ManagedDir = TempDir;

/// Keep the private root and its temporary parent alive across registrations.
#[cfg(windows)]
pub struct ManagedDir {
    parent: TempDir,
    path: std::path::PathBuf,
}

#[cfg(windows)]
impl ManagedDir {
    /// Create an empty directory without installing an owner seal.
    pub fn new() -> io::Result<Self> {
        Self::private_child(TempDir::new()?)
    }

    /// Keep the private directory on a caller-selected test volume.
    pub fn new_in(volume: &Path) -> io::Result<Self> {
        Self::private_child(TempDir::new_in(volume)?)
    }

    fn private_child(parent: TempDir) -> io::Result<Self> {
        let path = parent.path().join("r");
        create_private_directory(&path)?;
        Ok(Self { parent, path })
    }

    /// Return the private directory under the temporary parent.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Remove both directories, reporting any leaked handle.
    pub fn close(self) -> io::Result<()> {
        self.parent.close()
    }
}

/// Create one private directory at a fixed location inside a test fixture.
#[cfg(unix)]
pub fn create_private_directory(path: &Path) -> io::Result<()> {
    std::fs::create_dir(path)
}

/// Create one private directory at a fixed location inside a test fixture.
#[cfg(windows)]
pub fn create_private_directory(path: &Path) -> io::Result<()> {
    use ito_winfs_sys::open::{Kind, child};
    use std::{fs::File, os::windows::fs::OpenOptionsExt};

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let directory = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path.parent().expect("fixture parent"))?;
    child(
        &directory,
        path.file_name().expect("fixture name"),
        Kind::CreateDirectory,
    )?;
    Ok(())
}

/// Register an empty private directory and retain its cleanup guard.
pub fn managed_root(profile: ProfileId) -> (ManagedDir, Root) {
    let directory = ManagedDir::new().expect("private test directory");
    let root = Root::register(directory.path(), profile).expect("register private root");
    (directory, root)
}
