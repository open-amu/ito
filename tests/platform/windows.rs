//! Verify Windows-specific guarantees alongside the shared root contracts.
#![cfg(windows)]

#[cfg(feature = "windows-fixtures")]
#[path = "windows/admin.rs"]
mod admin;
#[path = "windows/locks.rs"]
mod locks;
#[path = "windows/paths.rs"]
mod paths;
#[path = "windows/privacy.rs"]
mod privacy;
#[path = "windows/records.rs"]
mod records;
#[path = "windows/sparse.rs"]
mod sparse;
#[path = "windows/sqlite.rs"]
mod sqlite;
#[cfg(feature = "windows-fixtures")]
#[path = "windows/sync.rs"]
mod sync;
#[cfg(feature = "windows-fixtures")]
#[path = "windows/volumes.rs"]
mod volumes;
#[path = "windows/writeback.rs"]
mod writeback;

use std::{fs::File, os::windows::fs::OpenOptionsExt, path::Path};

use ito_fs::Root;
use ito_ports::{
    files::{FileKind, FileRoot, Target},
    store::{ProfileId, StoreFailure},
};
use ito_winfs_sys::handles;

fn profile() -> ProfileId {
    ProfileId::new(7).expect("profile")
}

fn payload(path: &str) -> Target {
    Target {
        kind: FileKind::Payload,
        path: path.into(),
    }
}

fn pin(path: &Path) -> File {
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    File::options()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .expect("fixture")
}
