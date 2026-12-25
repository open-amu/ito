//! Elevated CI can exercise the syscall but cannot certify a normal desktop session.

use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::ERROR_BAD_LENGTH,
    Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

const SIZE: u32 = size_of::<TOKEN_ELEVATION>() as u32;

pub(super) fn require_ordinary_user() -> io::Result<()> {
    let (bytes, elevation) = query(SIZE)?;
    validate(bytes, elevation.TokenIsElevated)
}

fn validate(bytes: u32, elevated: u32) -> io::Result<()> {
    if bytes != SIZE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if elevated != 0 {
        return Err(io::Error::other(
            "volume acceptance requires a non-elevated process",
        ));
    }
    Ok(())
}

fn query(capacity: u32) -> io::Result<(u32, TOKEN_ELEVATION)> {
    if capacity > SIZE {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut handle = null_mut();
    // SAFETY: The process pseudo-handle is valid for this thread. Only a
    // successful open initializes the unique token handle in this stack slot.
    #[expect(unsafe_code, reason = "query the process running the flush")]
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: OpenProcessToken transferred ownership. OwnedHandle closes it
    // exactly once on every exit, including a failed information request.
    #[expect(unsafe_code, reason = "own the successful token open")]
    let token = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut value = TOKEN_ELEVATION::default();
    let mut bytes = 0;
    // SAFETY: The live token is borrowed. Both outputs are aligned and writable
    // through the synchronous call, with capacity bounded by the object above.
    #[expect(
        unsafe_code,
        reason = "read TokenElevation without administrator rights"
    )]
    let result = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&raw mut value).cast(),
            capacity,
            &mut bytes,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((bytes, value))
}

#[test]
fn elevated_or_incomplete_token_information_cannot_certify_a_volume() -> io::Result<()> {
    validate(SIZE, 0)?;
    assert!(validate(SIZE, 1).is_err());
    assert!(validate(SIZE - 1, 0).is_err());
    assert!(validate(SIZE + 1, 0).is_err());
    Ok(())
}

#[test]
fn a_short_token_buffer_preserves_the_kernel_error() {
    let error = query(SIZE - 1).err().expect("short buffer");
    assert_eq!(error.raw_os_error(), Some(ERROR_BAD_LENGTH as i32));
    assert!(query(SIZE + 1).is_err());
    assert!(query(SIZE).is_ok());
}
