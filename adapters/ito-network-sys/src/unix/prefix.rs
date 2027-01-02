//! A Darwin netmask can end before its zero suffix. Never read across a
//! short record or count set bits across a hole as a valid prefix.

use std::{
    io::{self, ErrorKind::InvalidData},
    mem::offset_of,
};

// SAFETY: The caller supplies a non-null sockaddr header with readable
// family and length fields, or a short Darwin record with a length byte.
#[expect(
    unsafe_code,
    reason = "inspect the native header before narrowing the address"
)]
pub(super) unsafe fn header(raw: *const libc::sockaddr) -> io::Result<(i32, usize)> {
    #[cfg(target_vendor = "apple")]
    let length = {
        // SAFETY: Darwin sockaddr records begin with the length byte.
        let length = usize::from(unsafe { raw.cast::<u8>().read() });
        if length < 2 {
            return Err(InvalidData.into());
        }
        length
    };
    // SAFETY: A complete header contains the family field. Darwin's
    // variable-length records need not satisfy sockaddr alignment.
    let family = i32::from(unsafe { (&raw const (*raw).sa_family).read_unaligned() });
    #[cfg(not(target_vendor = "apple"))]
    let length = match family {
        libc::AF_INET => size_of::<libc::sockaddr_in>(),
        libc::AF_INET6 => size_of::<libc::sockaddr_in6>(),
        _ => 0,
    };
    Ok((family, length))
}

// SAFETY: The caller supplies a non-null netmask of the reported length
// on Darwin, or a full record for its declared family on Linux and Android.
#[expect(unsafe_code, reason = "copy only the initialized netmask bytes")]
pub(super) unsafe fn read(raw: *const libc::sockaddr, family: i32) -> io::Result<u8> {
    #[cfg(target_vendor = "apple")]
    // SAFETY: Even a compact zero mask carries a leading length byte.
    if unsafe { raw.cast::<u8>().read() } == 0 {
        return Ok(0);
    }
    // SAFETY: The caller provides the native header for this netmask.
    let (kind, length) = unsafe { header(raw) }?;
    if kind != family && !(cfg!(target_vendor = "apple") && kind == libc::AF_UNSPEC) {
        return Err(InvalidData.into());
    }
    let (offset, width, capacity) = match family {
        libc::AF_INET => (
            offset_of!(libc::sockaddr_in, sin_addr),
            4,
            size_of::<libc::sockaddr_in>(),
        ),
        libc::AF_INET6 => (
            offset_of!(libc::sockaddr_in6, sin6_addr),
            16,
            size_of::<libc::sockaddr_in6>(),
        ),
        _ => return Err(InvalidData.into()),
    };
    if length > capacity {
        return Err(InvalidData.into());
    }
    let mut mask = [0u8; 16];
    let count = length.saturating_sub(offset).min(width);
    if count != 0 {
        // SAFETY: The offset and count stay within the supplied record.
        // The fresh local array cannot alias the source and holds 16 bytes.
        unsafe {
            raw.cast::<u8>()
                .add(offset)
                .copy_to_nonoverlapping(mask.as_mut_ptr(), count);
        }
    }
    let bits = u128::from_be_bytes(mask);
    let prefix = bits.leading_ones();
    if prefix != bits.count_ones() {
        return Err(InvalidData.into());
    }
    Ok(prefix as u8)
}
