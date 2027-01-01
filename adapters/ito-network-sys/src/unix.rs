//! Keep interface identities on the same bounded snapshot as their
//! prefixes. An address alone cannot identify its owner.

#[cfg(test)]
mod tests;

mod prefix;

use crate::{MAX_RECORDS, NetworkSurvey};
use std::{
    ffi::CStr,
    io::{self, ErrorKind::InvalidData},
    net::{IpAddr, Ipv6Addr},
    ptr::NonNull,
};

/// Sole owner of a successful libc snapshot until the synchronous sample
/// returns or unwinds. Traverse at most MAX_RECORDS, including non-IP rows.
struct AddressList(NonNull<libc::ifaddrs>);

impl Drop for AddressList {
    fn drop(&mut self) {
        // SAFETY: Only addresses constructs this owner from a successful
        // getifaddrs. No caller retains a borrow or frees a node separately.
        #[expect(unsafe_code, reason = "return the entire snapshot to libc")]
        unsafe {
            libc::freeifaddrs(self.0.as_ptr());
        }
    }
}

pub(super) fn addresses(survey: &mut NetworkSurvey) -> io::Result<()> {
    let mut head = std::ptr::null_mut();
    // SAFETY: libc receives a writable pointer slot for this call only.
    #[expect(unsafe_code, reason = "read the local interface table")]
    let result = unsafe { libc::getifaddrs(&mut head) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    let Some(list) = NonNull::new(head).map(AddressList) else {
        return Ok(());
    };
    // SAFETY: The owned libc list and its nested pointers live until
    // collection finishes. Only numeric observations leave this call.
    #[expect(unsafe_code, reason = "borrow the successful getifaddrs result")]
    unsafe {
        collect(survey, list.0.as_ptr(), native_index)
    }
}

fn native_index(name: &CStr) -> u32 {
    // SAFETY: The CStr guarantees a live, terminated name. The lookup
    // borrows it synchronously and returns only a numeric index.
    #[expect(unsafe_code, reason = "read the interface's current OS index")]
    unsafe {
        libc::if_nametoindex(name.as_ptr())
    }
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
pub(super) fn index(name: &[u8]) -> io::Result<u32> {
    if name.is_empty() || name.len() >= libc::IF_NAMESIZE {
        return Err(InvalidData.into());
    }
    let mut buffer = [0; libc::IF_NAMESIZE];
    buffer[..name.len()].copy_from_slice(name);
    let name = CStr::from_bytes_with_nul(&buffer[..=name.len()]).map_err(|_| InvalidData)?;
    let owner = native_index(name);
    if owner == 0 {
        return Err(io::ErrorKind::AddrNotAvailable.into());
    }
    Ok(owner)
}

// SAFETY: The caller owns the complete linked list for this call. Each
// non-null name is a C string. Each non-null address and mask is readable
// up to its length on Darwin, or its family's size on Linux and Android.
#[expect(unsafe_code, reason = "traverse a borrowed platform address list")]
unsafe fn collect(
    survey: &mut NetworkSurvey,
    mut next: *const libc::ifaddrs,
    lookup: fn(&CStr) -> u32,
) -> io::Result<()> {
    let mut remaining = MAX_RECORDS;
    while !next.is_null() {
        remaining = remaining.checked_sub(1).ok_or(InvalidData)?;
        // SAFETY: The caller provides an aligned, live node for each link.
        let entry = unsafe { &*next };
        next = entry.ifa_next;
        let address = entry.ifa_addr;
        if address.is_null() {
            continue;
        }
        // SAFETY: The caller guarantees access to each non-null header.
        let (family, length) = unsafe { prefix::header(address) }?;
        if family != libc::AF_INET && family != libc::AF_INET6 {
            continue;
        }
        if entry.ifa_name.is_null() || entry.ifa_netmask.is_null() {
            return Err(InvalidData.into());
        }
        // SAFETY: The caller preserves all non-null names including the NUL.
        let name = unsafe { CStr::from_ptr(entry.ifa_name) };
        if name.is_empty() || name.to_bytes().len() >= libc::IF_NAMESIZE {
            return Err(InvalidData.into());
        }
        let owner = lookup(name);
        if owner == 0 {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        // SAFETY: The family and checked length cover these exact fields.
        // Never form a reference to a possibly unaligned sockaddr.
        let ip = unsafe {
            if family == libc::AF_INET && length == size_of::<libc::sockaddr_in>() {
                let v4 = address.cast::<libc::sockaddr_in>();
                IpAddr::from(
                    (&raw const (*v4).sin_addr.s_addr)
                        .read_unaligned()
                        .to_ne_bytes(),
                )
            } else if family == libc::AF_INET6 && length == size_of::<libc::sockaddr_in6>() {
                let v6 = address.cast::<libc::sockaddr_in6>();
                let bytes = (&raw const (*v6).sin6_addr.s6_addr).read_unaligned();
                let scope = (&raw const (*v6).sin6_scope_id).read_unaligned();
                IpAddr::V6(scoped(bytes, scope, owner)?)
            } else {
                return Err(InvalidData.into());
            }
        };
        // SAFETY: The mask is a non-null record provided by the caller.
        // prefix checks its own length and family before copying any bytes.
        let bits = unsafe { prefix::read(entry.ifa_netmask, family) }?;
        survey.address(owner, ip, bits, entry.ifa_flags & libc::IFF_UP as u32 != 0)?;
    }
    Ok(())
}

fn scoped(bytes: [u8; 16], scope: u32, owner: u32) -> io::Result<Ipv6Addr> {
    if scope != 0 && scope != owner {
        return Err(InvalidData.into());
    }
    let ip = Ipv6Addr::from(bytes);
    #[cfg(target_vendor = "apple")]
    if ip.is_unicast_link_local() {
        // Darwin can embed a zone index in the second 16-bit word.
        // Keep only the canonical address and its independently read index.
        let zone = u16::from_be_bytes([bytes[2], bytes[3]]);
        if zone != 0 && u32::from(zone) != owner {
            return Err(InvalidData.into());
        }
        let mut canonical = bytes;
        canonical[2..4].fill(0);
        return Ok(Ipv6Addr::from(canonical));
    }
    Ok(ip)
}
