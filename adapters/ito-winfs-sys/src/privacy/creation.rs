//! Every new file and directory blocks parent inheritance before it can
//! be opened by anyone else. No existing ACL is modified.

use std::{ffi::c_void, io, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    },
};

/// Lend one self-relative descriptor for a synchronous create. The callback
/// must neither retain nor release it. Drop frees it on every return path.
pub(crate) fn with_private_descriptor<T>(
    create: impl FnOnce(*mut c_void) -> io::Result<T>,
) -> io::Result<T> {
    let owner = user_sid()?;
    let policy = format!("O:{owner}D:P(A;OICI;FA;;;{owner})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
    let descriptor = LocalDescriptor::parse(&policy)?;
    create(descriptor.0)
}

fn user_sid() -> io::Result<String> {
    use std::fmt::Write;

    let sid = super::user::current()?;
    // SID authorities are big-endian, subauthorities little-endian.
    let mut authority = [0_u8; 8];
    authority[2..].copy_from_slice(&sid[2..8]);
    let authority = u64::from_be_bytes(authority);
    let mut text = if authority > u64::from(u32::MAX) {
        format!("S-1-0x{authority:012x}")
    } else {
        format!("S-1-{authority}")
    };
    for &rid in sid[8..].as_chunks::<4>().0 {
        write!(text, "-{}", u32::from_le_bytes(rid)).map_err(io::Error::other)?;
    }
    Ok(text)
}

struct LocalDescriptor(*mut c_void);

impl LocalDescriptor {
    fn parse(policy: &str) -> io::Result<Self> {
        let policy: Vec<_> = policy.encode_utf16().chain([0]).collect();
        let mut raw = null_mut();
        // SAFETY: The terminated policy and writable output slot are live
        // until conversion returns. The optional length is not requested.
        #[expect(unsafe_code, reason = "build a protected creation descriptor")]
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                policy.as_ptr(),
                SDDL_REVISION_1,
                &mut raw,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(raw))
    }
}

impl Drop for LocalDescriptor {
    fn drop(&mut self) {
        // SAFETY: A successful conversion transferred exactly one local
        // allocation. The callback has returned and no other owner exists.
        #[expect(unsafe_code, reason = "release the converted descriptor")]
        unsafe {
            LocalFree(self.0);
        }
    }
}

#[cfg(test)]
pub(super) fn sample(policy: &str) -> io::Result<Vec<u8>> {
    let descriptor = LocalDescriptor::parse(policy)?;
    // SAFETY: The converter produced this valid self-relative descriptor.
    // Its single allocation covers the returned length until the copy ends.
    #[expect(
        unsafe_code,
        reason = "construct test inputs without changing real permissions"
    )]
    let bytes = unsafe {
        let size = windows_sys::Win32::Security::GetSecurityDescriptorLength(descriptor.0);
        std::slice::from_raw_parts(descriptor.0.cast::<u8>(), size as usize)
    };
    Ok(bytes.to_vec())
}
