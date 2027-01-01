//! Only clone private data, never export a managed stamp or unrelated
//! metadata. A failed clone must not turn into a write on a different object.

use super::{Errno, File, Result, StoreFailure, create_file, failure};
#[cfg(test)]
mod tests;

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn clone_or_create(parent: &File, name: &str, source: &File) -> Result<(File, bool)> {
    // FICLONE shares data extents only. The destination is our own new
    // empty descriptor, including across a refusal on another filesystem.
    let file = create_file(parent, name)?;
    match rustix::fs::ioctl_ficlone(&file, source) {
        Ok(()) => Ok((file, true)),
        Err(Errno::XDEV | Errno::NOTTY | Errno::OPNOTSUPP | Errno::NOSYS | Errno::INVAL)
            if file
                .metadata()
                .map_err(|_| StoreFailure::Unavailable)?
                .len()
                == 0 =>
        {
            Ok((file, false))
        }
        Err(error) => Err(failure(error)),
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn inherited_provenance(file: &File, parent: &File) -> bool {
    use rustix::fs::fgetxattr;

    // The OS can mark every new file and directory made by the host.
    // Permit that mark only when the destination already carries it.
    let mut current = [0; 64];
    let mut inherited = [0; 64];
    let key = "com.apple.provenance";
    let Ok(size) = fgetxattr(file, key, &mut current[..]) else {
        return false;
    };
    size != 0
        && fgetxattr(parent, key, &mut inherited[..]) == Ok(size)
        && current[..size] == inherited[..size]
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
fn managed_metadata(parent: &File, file: &File, attribute: &str) -> Result<bool> {
    // Darwin also copies mode bits, flags and extended attributes.
    // Restrict this optimization to ordinary private managed files.
    let info = rustix::fs::fstat(file).map_err(failure)?;
    if info.st_mode & 0o7777 != 0o600 || info.st_flags != 0 {
        return Ok(false);
    }
    let mut names = [0_u8; 64];
    match rustix::fs::flistxattr(file, &mut names[..]) {
        Ok(size) => {
            let mut stamped = false;
            for key in names[..size].split_inclusive(|&byte| byte == 0) {
                if key.strip_suffix(&[0]) == Some(attribute.as_bytes()) {
                    stamped = true;
                } else if key != b"com.apple.provenance\0" || !inherited_provenance(file, parent) {
                    return Ok(false);
                }
            }
            Ok(stamped)
        }
        Err(Errno::RANGE) => Ok(false),
        Err(error) => Err(failure(error)),
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) fn clone_or_create(parent: &File, name: &str, source: &File) -> Result<(File, bool)> {
    use super::{OpenMode, StampKind, attributes::attribute, identity, open_file};
    use rustix::fs::{CloneFlags, fclonefileat, fgetxattr, fremovexattr};

    let key = attribute(StampKind::Artifact);
    if !managed_metadata(parent, source, key)? {
        return Ok((create_file(parent, name)?, false));
    }
    let mut original = [0; 2048];
    let size = fgetxattr(source, key, &mut original[..]).map_err(failure)?;
    match fclonefileat(source, parent, name, CloneFlags::NOOWNERCOPY) {
        Ok(()) => {}
        Err(Errno::XDEV | Errno::NOTSUP | Errno::NOSYS) => {
            return Ok((create_file(parent, name)?, false));
        }
        Err(error) => return Err(failure(error)),
    }
    // The syscall creates a name, not a handle. Require the copied original
    // stamp on a different, single-link object before touching any attribute.
    let file = open_file(parent, name, OpenMode::Positioned)?;
    let mut copied = [0; 2048];
    if identity(&file)? == identity(source)?
        || !managed_metadata(parent, &file, key)?
        || fgetxattr(&file, key, &mut copied[..]).map_err(failure)? != size
        || copied[..size] != original[..size]
    {
        return Err(StoreFailure::Unauthorized);
    }
    fremovexattr(&file, key).map_err(failure)?;
    super::check_stamp_absent(&file, StampKind::Artifact)?;
    Ok((file, true))
}
