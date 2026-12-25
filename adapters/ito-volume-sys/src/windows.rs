//! Bind the full volume serial to its filesystem. The legacy 32-bit
//! volume query alone cannot distinguish all managed roots.

use std::{fs::File, io, os::windows::io::AsRawHandle, ptr};
use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx, GetVolumeInformationByHandleW,
    },
    System::SystemServices::{FILE_NAMED_STREAMS, FILE_PERSISTENT_ACLS},
};

use super::VolumeId;

#[cfg(test)]
mod tests;

enum Filesystem {
    Ntfs,
    Refs,
}

impl Filesystem {
    fn decode(name: &[u16], flags: u32) -> io::Result<Self> {
        let required = FILE_NAMED_STREAMS | FILE_PERSISTENT_ACLS;
        if flags & required != required {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let length = name
            .iter()
            .position(|&unit| unit == 0)
            .ok_or(io::ErrorKind::InvalidData)?;
        let name = &name[..length];
        if name.iter().copied().eq("NTFS".encode_utf16()) {
            return Ok(Self::Ntfs);
        }
        if name.iter().copied().eq("ReFS".encode_utf16()) {
            return Ok(Self::Refs);
        }
        Err(io::ErrorKind::Unsupported.into())
    }

    fn encode(&self, serial: u64) -> io::Result<VolumeId> {
        if serial == 0 {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&serial.to_be_bytes());
        bytes[8] = match self {
            Self::Ntfs => 1,
            Self::Refs => 2,
        };
        VolumeId::new(bytes, None)
    }

    fn admit(&self, serial: u64) -> io::Result<VolumeId> {
        match self {
            Self::Ntfs => self.encode(serial),
            // ReFS needs independent directory flush and named stream evidence.
            Self::Refs => Err(io::ErrorKind::Unsupported.into()),
        }
    }
}

pub(super) fn identify(file: &File) -> io::Result<VolumeId> {
    let mut flags = 0;
    let mut name = [u16::MAX; 261];
    let mut id = FILE_ID_INFO::default();
    // SAFETY: The caller lends a live directory for both synchronous queries.
    // The filesystem buffer length counts UTF-16 units. FileIdInfo receives
    // an aligned FILE_ID_INFO in bytes. Neither query keeps the pointers.
    #[expect(unsafe_code, reason = "query the volume through its directory handle")]
    unsafe {
        if GetVolumeInformationByHandleW(
            file.as_raw_handle(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut flags,
            name.as_mut_ptr(),
            name.len() as u32,
        ) == 0
            || GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&raw mut id).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Filesystem::decode(&name, flags)?.admit(id.VolumeSerialNumber)
}
