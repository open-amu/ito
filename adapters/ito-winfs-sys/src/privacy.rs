//! Inspect the pinned object under the effective user. New objects receive
//! their complete protected permissions in the same call that creates them.

mod access;
mod creation;
#[cfg(test)]
mod tests;
mod user;

pub(crate) use creation::with_private_descriptor;

use std::{fs::File, io, os::windows::io::AsRawHandle};
use windows_sys::Win32::{
    Foundation::{ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER},
    Security::{
        DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, LABEL_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION,
    },
};

/// Synchronously verify ownership, write permissions and integrity on a
/// borrowed file or directory opened with READ_CONTROL. This never changes
/// permissions or closes the handle. A failure grants no access. Check a
/// different location or retry after a transient query error.
pub fn check_private(file: &File) -> io::Result<()> {
    // SAFETY: Only a snapshot of the borrowed object is inspected.
    verify(file, access::private)
}

/// Verify a newly reserved file has a private DACL protected against further
/// inheritance. On failure abandon the reservation. The caller retains the file.
pub fn check_protected(file: &File) -> io::Result<()> {
    // SAFETY: The descriptor and its flags come from the same bounded query.
    verify(file, access::protected)
}

/// Require a private directory whose inheritable file grants are safe for
/// children created by a library. No permissions are modified. The owner
/// keeps the directory pinned while opening any children.
pub fn check_private_parent(directory: &File) -> io::Result<()> {
    // SAFETY: Both checks borrow the same live directory synchronously.
    crate::handles::check_kind(directory, true)?;
    verify(directory, access::private_parent)
}

fn verify(file: &File, accepts: fn(&[u8], &[u8]) -> bool) -> io::Result<()> {
    // SAFETY: Both queries borrow live handles. The policy compares only
    // owned snapshots and never follows a pointer supplied by an ACE.
    let user = user::current()?;
    let descriptor = Descriptor::read(file, 256)?;
    if !accepts(descriptor.bytes(), &user) {
        return Err(io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32));
    }
    Ok(())
}

// Both ACL lengths are 16-bit byte counts. Leave room for the header and
// owner SID. A changing descriptor gets only one retry and no partial reads.
const MAX_BYTES: usize = 2 * u16::MAX as usize + 256;

struct Descriptor {
    words: Vec<u32>,
    length: usize,
}

impl Descriptor {
    fn read(file: &File, initial_words: usize) -> io::Result<Self> {
        if !(1..=MAX_BYTES / size_of::<u32>()).contains(&initial_words) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut words = vec![0_u32; initial_words];
        // Request just the integrity labels from the SACL. Reading the entire
        // audit list would require privileges a desktop user does not have.
        let requested =
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION;
        let mut retried = false;
        loop {
            let mut length = 0;
            let capacity = size_of_val(words.as_slice()) as u32;
            // SAFETY: The File borrow pins the handle. The DWORD-aligned buffer
            // covers capacity bytes and both outputs live through the call.
            #[expect(unsafe_code, reason = "read a self-relative descriptor by handle")]
            let ok = unsafe {
                GetKernelObjectSecurity(
                    file.as_raw_handle(),
                    requested,
                    words.as_mut_ptr().cast(),
                    capacity,
                    &mut length,
                )
            };
            if ok != 0 {
                if length > capacity {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                return Ok(Self {
                    words,
                    length: length as usize,
                });
            }
            let error = io::Error::last_os_error();
            if retried
                || error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
                || length <= capacity
                || length as usize > MAX_BYTES
            {
                return Err(error);
            }
            retried = true;
            words.resize((length as usize).div_ceil(size_of::<u32>()), 0);
        }
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: read bounds length by the initialized allocation. The
        // descriptor stays immutable and alive for the returned borrow.
        #[expect(unsafe_code, reason = "inspect the aligned result as bytes")]
        unsafe {
            std::slice::from_raw_parts(self.words.as_ptr().cast(), self.length)
        }
    }
}
