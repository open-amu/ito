//! Resolve one name at a time under a live handle. Neither a full path nor
//! a caller-supplied stream name can be substituted for a child component.

mod cloud;
mod deletion;
mod native;
mod scan;
mod sparse;
mod stream;
mod volume;

use std::{ffi::OsStr, fs::File, io, os::windows::ffi::OsStrExt};

use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_FILENAME_EXCED_RANGE},
    Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY,
};

use crate::handles::attributes;

pub use cloud::check_local_directory;
pub use deletion::{deletion, erase, isolate, publication};
pub use scan::{entries, flush_handle, is_empty};
pub use sparse::create_sparse_child;
pub use stream::{Stream, check_stream_absent, create_stream, read_stream};
pub use volume::volume_root;

/// Each successful open returns one synchronous, non-inheritable file.
/// The caller releases it by dropping the file, including on cancellation.
#[derive(Clone, Copy)]
pub enum Kind {
    /// Traverse and list an existing directory.
    Directory,
    /// Read an existing file or acquire a lease.
    Read,
    /// Recheck metadata and ownership while a separate data handle
    /// pins this file. Alone this does not enforce data sharing conflicts.
    Audit,
    /// Read an existing file and write only at its end.
    Append,
    /// Read and write an existing file at explicit offsets.
    Positioned,
    /// Flush an existing pinned file with write access but no data read access.
    Writeback,
    /// Exclusively create a private directory.
    CreateDirectory,
    /// Exclusively create a private readable and writable file.
    CreateFile,
    /// Exclusively create a private directory with the hidden attribute.
    CreateHiddenDirectory,
    /// Exclusively create a private readable and writable hidden file.
    CreateHiddenFile,
}

/// Open one child of a pinned directory. Reparse points are refused even
/// when they name a local target. No open requests delete sharing.
/// At admission, call [`check_local_directory`] once on the existing
/// directory or on its parent before creating a new directory.
pub fn child(parent: &File, name: &OsStr, kind: Kind) -> io::Result<File> {
    let mut component = component(name)?;
    require_directory(parent)?;
    // SAFETY: Only one validated component reaches the relative open.
    // The borrow pins the parent through completion of the operation.
    let file = native::open(Some(parent), &mut component, native::Request::Child(kind))?;
    match kind {
        Kind::Directory | Kind::CreateDirectory | Kind::CreateHiddenDirectory => {
            require_directory(&file)?
        }
        Kind::Read
        | Kind::Audit
        | Kind::Append
        | Kind::Positioned
        | Kind::Writeback
        | Kind::CreateFile
        | Kind::CreateHiddenFile => {
            if attributes(&file)? & FILE_ATTRIBUTE_DIRECTORY != 0 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
    }
    Ok(file)
}

/// Count any existing entry, including a reparse point, without following
/// it. Only a confirmed missing name permits a fresh reservation.
pub fn entry_exists(parent: &File, name: &OsStr) -> io::Result<bool> {
    let mut component = component(name)?;
    require_directory(parent)?;
    // SAFETY: The parent is borrowed, the name is one component, and the
    // attribute-only handle never escapes this existence test.
    match native::open(Some(parent), &mut component, native::Request::Probe) {
        Ok(_) => Ok(true),
        Err(error) if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => Ok(false),
        Err(error) => Err(error),
    }
}

// NTFS and ReFS limit each component to 255 UTF-16 code units.
const MAX_COMPONENT_UNITS: usize = 255;

fn component(name: &OsStr) -> io::Result<Vec<u16>> {
    let units: Vec<_> = name.encode_wide().take(MAX_COMPONENT_UNITS + 1).collect();
    if units.len() > MAX_COMPONENT_UNITS {
        return Err(io::Error::from_raw_os_error(
            ERROR_FILENAME_EXCED_RANGE as i32,
        ));
    }
    if units.is_empty()
        || units.ends_with(&[u16::from(b' ')])
        || units.ends_with(&[u16::from(b'.')])
        || units.iter().any(|&unit| {
            unit < 32 || u8::try_from(unit).is_ok_and(|byte| br#"\/:"*?<>|"#.contains(&byte))
        })
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(units)
}

fn require_directory(file: &File) -> io::Result<()> {
    if attributes(file)? & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
