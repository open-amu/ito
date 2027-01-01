//! Validate Darwin volume identity and isolate descriptor-specific system calls.

#[cfg(target_os = "macos")]
pub(super) mod writeback;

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
    require_ownership(file)?;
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

// FAT drivers can synthesize both a UUID and AppleDouble xattrs.
// Neither proves that the mounted volume enforces private ownership.
fn check_mount(name: &[u8], flags: u32) -> io::Result<()> {
    let local = flags & libc::MNT_LOCAL as u32 != 0;
    let owners = flags & libc::MNT_IGNORE_OWNERSHIP as u32 == 0;
    let supported = name == b"apfs" || (name == b"hfs" && flags & libc::MNT_JOURNALED as u32 != 0);
    if !local || !owners || !supported {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(())
}

fn require_ownership(file: &File) -> io::Result<()> {
    let mut output = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: The directory descriptor stays live. fstatfs initializes one
    // caller-owned statfs on success without keeping a pointer to it.
    #[expect(unsafe_code, reason = "Darwin mount flags require fstatfs")]
    let mount = unsafe {
        if libc::fstatfs(file.as_raw_fd(), output.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        output.assume_init()
    };
    let name = mount.f_fstypename.map(|byte| byte as u8);
    let kind =
        std::ffi::CStr::from_bytes_until_nul(&name).map_err(|_| io::ErrorKind::InvalidData)?;
    check_mount(kind.to_bytes(), mount.f_flags)
}
