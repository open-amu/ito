//! Bound the spelling retained before opening any directory.

use super::{Path, PathBuf, ProfileError, StoreFailure};
use std::path::Component;

const MAX_ROOTS: usize = 8;
const MAX_BYTES: usize = 4096;

// Desktop Unix opens each component independently. Never copy a long
// run of separators into a registration or a listing.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn retained(path: &Path) -> Result<PathBuf, StoreFailure> {
    let mut name = PathBuf::new();
    for part in path.components() {
        if part.as_os_str().len() > MAX_BYTES - name.as_os_str().len() {
            return Err(StoreFailure::OutOfRange);
        }
        name.push(part);
        if name.as_os_str().len() > MAX_BYTES {
            return Err(StoreFailure::OutOfRange);
        }
    }
    Ok(name)
}

// Windows and mobile check the original spelling at the filesystem.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn retained(path: &Path) -> Result<PathBuf, StoreFailure> {
    if path.as_os_str().len() > MAX_BYTES {
        return Err(StoreFailure::OutOfRange);
    }
    Ok(path.to_owned())
}

pub(super) fn checked(
    database: &Path,
    default: &Path,
    additional: &[PathBuf],
) -> Result<Vec<PathBuf>, ProfileError> {
    if additional.len() >= MAX_ROOTS {
        return Err(StoreFailure::OutOfRange.into());
    }
    let mut paths = Vec::with_capacity(1 + additional.len());
    for path in std::iter::once(default).chain(additional.iter().map(PathBuf::as_path)) {
        let path = retained(path)?;
        if !path.is_absolute()
            || path.components().any(|p| p == Component::ParentDir)
            || std::iter::once(database)
                .chain(paths.iter().map(PathBuf::as_path))
                .any(|entry| path.starts_with(entry) || entry.starts_with(&path))
        {
            return Err(StoreFailure::InvalidPlan.into());
        }
        paths.push(path);
    }
    Ok(paths)
}
