//! Restrict the native open to synchronous handles and two dispositions.
//! Creating a private child never opens or modifies a pre-existing object.

use std::{
    fs::File,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle},
    ptr::{null, null_mut},
};

use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_CREATE, FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
            FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
        },
    },
    Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE, OBJ_CASE_INSENSITIVE, UNICODE_STRING},
        Storage::FileSystem::{
            DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_APPEND_DATA, FILE_ATTRIBUTE_HIDDEN,
            FILE_ATTRIBUTE_NORMAL, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_READ_DATA,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_WRITE_DATA,
            READ_CONTROL, SYNCHRONIZE,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

use super::Kind;
use crate::{nt_error, privacy::with_private_descriptor};

pub(super) enum Request {
    Child(Kind),
    Deletion,
    Publication,
    DeletionStamp,
    Probe,
    FlushDirectory,
    ReadStream,
    CreateStream,
}

pub(super) fn open(parent: Option<&File>, name: &mut [u16], request: Request) -> io::Result<File> {
    let length = u16::try_from(size_of_val(name)).map_err(|_| io::ErrorKind::InvalidInput)?;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: name.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.map_or(null_mut(), AsRawHandle::as_raw_handle),
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE,
        ..Default::default()
    };
    let control = READ_CONTROL | FILE_READ_ATTRIBUTES;
    let directory = control | FILE_LIST_DIRECTORY | FILE_TRAVERSE;
    let read = control | FILE_READ_DATA;
    let write = read | FILE_WRITE_DATA;
    let (rights, object, disposition) = match request {
        Request::Publication => (read | DELETE, FILE_NON_DIRECTORY_FILE, FILE_OPEN),
        Request::Deletion => (control | DELETE, FILE_NON_DIRECTORY_FILE, FILE_OPEN),
        Request::Probe => (FILE_READ_ATTRIBUTES, 0, FILE_OPEN),
        // Relative directory reopen also needs attribute access for
        // the final no-reparse check on the new handle.
        Request::FlushDirectory => (
            FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY | FILE_READ_ATTRIBUTES,
            FILE_DIRECTORY_FILE,
            FILE_OPEN,
        ),
        Request::Child(Kind::Directory) => (directory, FILE_DIRECTORY_FILE, FILE_OPEN),
        Request::Child(Kind::CreateDirectory | Kind::CreateHiddenDirectory) => (
            directory | FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY,
            FILE_DIRECTORY_FILE,
            FILE_CREATE,
        ),
        Request::Child(Kind::Audit) => (control, FILE_NON_DIRECTORY_FILE, FILE_OPEN),
        Request::Child(Kind::Read) | Request::ReadStream | Request::DeletionStamp => {
            (read, FILE_NON_DIRECTORY_FILE, FILE_OPEN)
        }
        Request::Child(Kind::Append) => {
            (read | FILE_APPEND_DATA, FILE_NON_DIRECTORY_FILE, FILE_OPEN)
        }
        Request::Child(Kind::Positioned) => (write, FILE_NON_DIRECTORY_FILE, FILE_OPEN),
        Request::Child(Kind::Writeback) => (
            control | FILE_WRITE_DATA,
            FILE_NON_DIRECTORY_FILE,
            FILE_OPEN,
        ),
        Request::Child(Kind::CreateFile | Kind::CreateHiddenFile) | Request::CreateStream => {
            (write, FILE_NON_DIRECTORY_FILE, FILE_CREATE)
        }
    };
    // Keep the main stream exclusive until the owner drops its deletion
    // handle. Only a read of its own stamp may share that delete access.
    let share = match request {
        Request::Deletion | Request::Publication => 0,
        Request::DeletionStamp => FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        Request::Child(_)
        | Request::Probe
        | Request::FlushDirectory
        | Request::ReadStream
        | Request::CreateStream => FILE_SHARE_READ | FILE_SHARE_WRITE,
    };
    // Set visibility as part of exclusive creation. Never reopen an existing
    // name to change its attributes, even after an interrupted reservation.
    let visibility = if matches!(
        request,
        Request::Child(Kind::CreateHiddenFile | Kind::CreateHiddenDirectory)
    ) {
        FILE_ATTRIBUTE_HIDDEN
    } else {
        FILE_ATTRIBUTE_NORMAL
    };
    let issue = |descriptor: *mut std::ffi::c_void| {
        let mut handle = null_mut();
        let mut status = IO_STATUS_BLOCK::default();
        let attributes = OBJECT_ATTRIBUTES {
            SecurityDescriptor: descriptor.cast(),
            ..attributes
        };
        // SAFETY: The parent, UTF-16 storage, attributes and status are live
        // until this synchronous call returns. Only with_private_descriptor
        // provides a non-null descriptor, valid for this closure's lifetime.
        #[expect(unsafe_code, reason = "resolve the name relative to the pinned parent")]
        let result = unsafe {
            NtCreateFile(
                &mut handle,
                rights | SYNCHRONIZE,
                &attributes,
                &mut status,
                null(),
                visibility,
                share,
                disposition,
                object | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                null(),
                0,
            )
        };
        if result < 0 {
            return Err(nt_error(result));
        }
        check_handle(handle)?;
        // SAFETY: A successful NtCreateFile transfers ownership of one
        // synchronous file handle. Only this File closes it.
        #[expect(unsafe_code, reason = "give the returned native handle a single owner")]
        Ok(unsafe { File::from_raw_handle(handle) })
    };
    // A named stream shares the object's security descriptor.
    match request {
        Request::Child(
            Kind::CreateDirectory
            | Kind::CreateFile
            | Kind::CreateHiddenFile
            | Kind::CreateHiddenDirectory,
        ) => with_private_descriptor(issue),
        Request::Child(
            Kind::Directory
            | Kind::Read
            | Kind::Audit
            | Kind::Append
            | Kind::Positioned
            | Kind::Writeback,
        )
        | Request::Probe
        | Request::Deletion
        | Request::Publication
        | Request::DeletionStamp
        | Request::FlushDirectory
        | Request::ReadStream
        | Request::CreateStream => issue(null_mut()),
    }
}

fn check_handle(handle: HANDLE) -> io::Result<()> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
