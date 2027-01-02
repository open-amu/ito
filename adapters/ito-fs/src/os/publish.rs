//! Only pinned ordinary files may change names. Keep the verified source
//! open across an atomic no-replace move on the same volume.

use crate::{Result, os};
use ito_ports::store::StoreFailure;
use std::fs::File;

#[cfg(unix)]
pub(crate) fn open(parent: &File, name: &str) -> Result<File> {
    let file = os::open_file(parent, name, os::OpenMode::Audit)?;
    os::lock_lease(&file, os::LeaseMode::Exclusive)?;
    Ok(file)
}

#[cfg(unix)]
pub(crate) use open as publication;

#[cfg(windows)]
pub(crate) fn open(parent: &File, name: &str) -> Result<File> {
    let file = ito_winfs_sys::open::deletion(parent, name.as_ref()).map_err(os::read_failure)?;
    verify(parent, name, file)
}

#[cfg(windows)]
pub(crate) fn publication(parent: &File, name: &str) -> Result<File> {
    let file = ito_winfs_sys::open::publication(parent, name.as_ref()).map_err(os::read_failure)?;
    verify(parent, name, file)
}

#[cfg(windows)]
fn verify(parent: &File, name: &str, file: File) -> Result<File> {
    os::check_private(&file, os::identity(parent)?.device())?;
    if os::stored_name(&file)? != name {
        return Err(StoreFailure::Unauthorized);
    }
    Ok(file)
}

#[cfg(unix)]
pub(crate) fn rename(
    file: &File,
    source: &File,
    current: &str,
    target: &File,
    next: &str,
) -> Result<()> {
    use rustix::{
        fs::{RenameFlags, renameat_with},
        io::Errno,
    };
    let live = os::open_file(source, current, os::OpenMode::Audit)?;
    os::check_identity(&live, os::identity(file)?)?;
    renameat_with(source, current, target, next, RenameFlags::NOREPLACE).map_err(
        |error| match error {
            Errno::EXIST | Errno::NOTEMPTY => StoreFailure::RequestConflict,
            Errno::BUSY | Errno::AGAIN => StoreFailure::Busy,
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            Errno::NOTSUP => StoreFailure::Unavailable,
            Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP | Errno::XDEV => {
                StoreFailure::Unavailable
            }
            _ => StoreFailure::OutcomeUnknown,
        },
    )
}

#[cfg(windows)]
pub(crate) fn rename(
    file: &File,
    _source: &File,
    _current: &str,
    target: &File,
    next: &str,
) -> Result<()> {
    ito_winfs_sys::open::isolate(file, target, next.as_ref()).map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            StoreFailure::RequestConflict
        } else {
            StoreFailure::OutcomeUnknown
        }
    })
}

// Unix has no conditional unlink-by-inode. Only a verified private
// isolation slot is eligible. Reopen at the pinned directory and check
// the single link again while retaining the original object and its lock.
#[cfg(unix)]
pub(crate) fn erase(file: &File, parent: &File, name: &str) -> Result<()> {
    use rustix::fs::{AtFlags, unlinkat};
    let live = os::open_file(parent, name, os::OpenMode::Audit)?;
    os::check_identity(&live, os::identity(file)?)?;
    unlinkat(parent, name, AtFlags::empty()).map_err(|_| StoreFailure::OutcomeUnknown)
}

#[cfg(windows)]
pub(crate) fn erase(file: &File, _parent: &File, _name: &str) -> Result<()> {
    ito_winfs_sys::open::erase(file).map_err(|_| StoreFailure::OutcomeUnknown)
}
