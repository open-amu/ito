//! An elevated Windows account can create temporary directories owned by
//! Administrators. Give every test profile its own explicitly owned child.

#[cfg(not(windows))]
pub(crate) use tempfile::{TempDir, tempdir};

#[cfg(windows)]
pub(crate) struct TempDir {
    _parent: tempfile::TempDir,
    path: std::path::PathBuf,
}

#[cfg(windows)]
impl TempDir {
    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }
}

#[cfg(windows)]
pub(crate) fn tempdir() -> std::io::Result<TempDir> {
    use ito_winfs_sys::open::{Kind, child};
    use std::{ffi::OsStr, fs::File, os::windows::fs::OpenOptionsExt};

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let parent = tempfile::tempdir()?;
    let directory = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(parent.path())?;
    let name = OsStr::new("db");
    child(&directory, name, Kind::CreateDirectory)?;
    Ok(TempDir {
        path: parent.path().join(name),
        _parent: parent,
    })
}
