//! Read only the volume UUID. Reject a truncated or unexpected attribute list.

use std::{fs::File, io, os::fd::AsRawFd};

#[cfg(test)]
mod tests;

#[repr(C)]
struct Reply {
    length: u32,
    uuid: [u8; 16],
}

impl Reply {
    fn decode(self) -> io::Result<[u8; 16]> {
        if self.length as usize != size_of::<Self>() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(self.uuid)
    }
}

pub(super) fn uuid(file: &File) -> io::Result<[u8; 16]> {
    let mut request = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: 0,
        volattr: libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut reply = Reply {
        length: 0,
        uuid: [0; 16],
    };
    // SAFETY: The caller lends a live File. Both C-layout structures are
    // initialized, aligned and exclusively borrowed for this synchronous
    // call. Darwin writes at most the supplied buffer size and retains no pointers.
    #[expect(
        unsafe_code,
        reason = "Darwin exposes the volume UUID via fgetattrlist"
    )]
    let status = unsafe {
        libc::fgetattrlist(
            file.as_raw_fd(),
            (&raw mut request).cast(),
            (&raw mut reply).cast(),
            size_of::<Reply>(),
            libc::FSOPT_REPORT_FULLSIZE,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    reply.decode()
}
