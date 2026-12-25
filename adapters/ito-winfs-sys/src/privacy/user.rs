//! A host can impersonate another user. Fall back to the process token
//! only when the thread has no token, never when access to it failed.

use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::ERROR_NO_TOKEN,
    Security::{GetTokenInformation, SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER, TokenUser},
    System::Threading::{GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken},
};

const MAX_SID: usize = SECURITY_MAX_SID_SIZE as usize;

#[repr(C)]
struct Reply {
    header: TOKEN_USER,
    storage: [u8; MAX_SID],
}

pub(super) fn current() -> io::Result<Vec<u8>> {
    let token = effective_token()?;
    let mut reply = Reply {
        header: TOKEN_USER::default(),
        storage: [0; MAX_SID],
    };
    let mut length = 0;
    // SAFETY: The owned token remains open. Reply supplies the aligned
    // TOKEN_USER header and inline SID space for this synchronous query.
    #[expect(unsafe_code, reason = "read the user SID from the effective token")]
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            (&raw mut reply).cast(),
            size_of::<Reply>() as u32,
            &mut length,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // Resolve the pointer as an offset inside our own buffer before reading.
    let offset = reply
        .header
        .User
        .Sid
        .addr()
        .checked_sub(reply.storage.as_ptr().addr())
        .ok_or(io::ErrorKind::InvalidData)?;
    let available = (length as usize)
        .checked_sub(size_of::<TOKEN_USER>())
        .ok_or(io::ErrorKind::InvalidData)?;
    let bytes = reply
        .storage
        .get(offset..available)
        .ok_or(io::ErrorKind::InvalidData)?;
    Ok(super::access::sid(bytes)
        .ok_or(io::ErrorKind::InvalidData)?
        .to_vec())
}

fn effective_token() -> io::Result<OwnedHandle> {
    let mut handle = null_mut();
    // SAFETY: The current thread pseudo-handle is valid for this call and
    // the local handle slot receives ownership only on success.
    #[expect(unsafe_code, reason = "honor thread impersonation")]
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut handle) } == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_NO_TOKEN as i32) {
            return Err(error);
        }
        // SAFETY: The current process pseudo-handle is valid. No thread
        // token was opened, so the output slot is still free.
        #[expect(unsafe_code, reason = "query the process user without impersonation")]
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    // SAFETY: Exactly one call succeeded, transferring a new token handle
    // which OwnedHandle closes on every exit from current.
    #[expect(unsafe_code, reason = "take sole ownership of the opened token")]
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}
