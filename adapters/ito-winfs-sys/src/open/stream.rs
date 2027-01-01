//! Only the two fixed stamp names can be resolved against the object itself.
//! A failed first write can leave a partial stream. Never replace or repair it.

use std::{
    fs::File,
    io::{self, Read, Write},
};

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SHARING_VIOLATION};

use super::{attributes, deletion::has_delete_access, native};

const LIMIT: usize = 64 * 1024;

/// Persistent Windows stamp names, independent of user-controlled file names.
#[derive(Clone, Copy)]
pub enum Stream {
    /// The random token for one registered directory.
    Root,
    /// Object identity and manifest role for a container or file.
    Artifact,
}

fn open(file: &File, stream: Stream, request: native::Request) -> io::Result<File> {
    let name = match stream {
        Stream::Root => ":ito.root.v1:$DATA",
        Stream::Artifact => ":ito.artifact.v1:$DATA",
    };
    let mut name: Vec<_> = name.encode_utf16().collect();
    native::open(Some(file), &mut name, request)
}

/// Require positive evidence of an absent stamp stream before adopting
/// a directory. A pre-existing stream or unsupported query fails closed.
pub fn check_stream_absent(file: &File, stream: Stream) -> io::Result<()> {
    // A failed query on the base object cannot certify an absent stream.
    attributes(file)?;
    // SAFETY: The object stays borrowed for the entire probe and the
    // independent stream handle, if any, is closed before returning.
    match open(file, stream, native::Request::ReadStream) {
        Err(error) if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(io::ErrorKind::PermissionDenied.into()),
    }
}

/// Exclusively install and flush up to 64 KiB on a pinned object. Failure
/// after creation requires inspection. The original handle stays open.
pub fn create_stream(file: &File, stream: Stream, bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > LIMIT {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: Only a fixed stream name can reach the native create.
    // The temporary synchronous stream never shares the caller's cursor.
    attributes(file)?;
    let mut handle = open(file, stream, native::Request::CreateStream)?;
    handle.write_all(bytes)?;
    handle.sync_all()
}

/// Read one complete stamp, rejecting shorter or longer streams. The caller
/// must discard the buffer on failure. Only the temporary stream is closed.
pub fn read_stream(file: &File, stream: Stream, bytes: &mut [u8]) -> io::Result<()> {
    if bytes.len() > LIMIT {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: The stream belongs to this call. The file backing the
    // relative lookup stays borrowed throughout the synchronous read.
    attributes(file)?;
    let mut handle = match open(file, stream, native::Request::ReadStream) {
        // NTFS checks delete sharing across all streams. Only the held
        // deletion pin may read its own artifact stamp through this conflict.
        Err(error)
            if matches!(stream, Stream::Artifact)
                && error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32)
                && has_delete_access(file)? =>
        {
            open(file, stream, native::Request::DeletionStamp)?
        }
        result => result?,
    };
    handle.read_exact(bytes)?;
    if handle.read(&mut [0])? != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}
