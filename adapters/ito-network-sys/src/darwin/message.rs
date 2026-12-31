//! Darwin NET_RT_DUMP is a packed sequence. Read bytes rather than
//! assuming Rust alignment or a fixed length for compact netmasks.

use std::io::{self, ErrorKind::InvalidData};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

// iOS exposes NET_RT_DUMP in sys/socket.h but omits net/route.h.
// Accept only Darwin's version 5 rt_msghdr. Check the shared wire
// offsets and constants against the macOS libc declarations.
const HEADER: usize = 92;
const VERSION: u8 = 5;
const GET: u8 = 4;
const UP: u32 = 1;
const GATEWAY: u32 = 2;
const EXCLUDED: u32 = 4 | 8 | 0x1000 | 0x0200_0000 | 0x2000_0000;

const _: () = {
    use std::mem::offset_of;
    assert!(size_of::<libc::sockaddr_in>() == 16);
    assert!(offset_of!(libc::sockaddr_in, sin_addr) == 4);
    assert!(size_of::<libc::sockaddr_in6>() == 28);
    assert!(offset_of!(libc::sockaddr_in6, sin6_addr) == 8);
    assert!(offset_of!(libc::sockaddr_in6, sin6_scope_id) == 24);
};

#[cfg(target_os = "macos")]
const _: () = {
    use libc::rt_msghdr;
    use std::mem::offset_of;
    assert!(size_of::<rt_msghdr>() == HEADER);
    assert!(offset_of!(rt_msghdr, rtm_msglen) == 0);
    assert!(offset_of!(rt_msghdr, rtm_version) == 2);
    assert!(offset_of!(rt_msghdr, rtm_type) == 3);
    assert!(offset_of!(rt_msghdr, rtm_index) == 4);
    assert!(offset_of!(rt_msghdr, rtm_flags) == 8);
    assert!(offset_of!(rt_msghdr, rtm_addrs) == 12);
    assert!(offset_of!(rt_msghdr, rtm_errno) == 24);
    assert!(libc::RTM_GET == GET as i32 && libc::RTM_VERSION == VERSION as i32);
    assert!(libc::RTF_UP == UP as i32 && libc::RTF_GATEWAY == GATEWAY as i32);
    assert!(libc::RTAX_MAX == 8 && libc::RTAX_DST == 0);
    assert!(libc::RTAX_GATEWAY == 1 && libc::RTAX_NETMASK == 2);
    assert!(
        EXCLUDED as i32
            == libc::RTF_HOST
                | libc::RTF_REJECT
                | libc::RTF_BLACKHOLE
                | libc::RTF_CONDEMNED
                | libc::RTF_DEAD
    );
};

pub(super) fn take(input: &mut &[u8]) -> io::Result<Option<(u32, IpAddr)>> {
    let header = input.first_chunk::<HEADER>().ok_or(InvalidData)?;
    let length = usize::from(u16::from_ne_bytes([header[0], header[1]]));
    if length < HEADER || header[2] != VERSION || header[3] != GET || header[24..28] != [0; 4] {
        return Err(InvalidData.into());
    }
    let (record, tail) = input.split_at_checked(length).ok_or(InvalidData)?;
    *input = tail;
    let flags = u32::from_ne_bytes([header[8], header[9], header[10], header[11]]);
    let bits = u32::from_ne_bytes([header[12], header[13], header[14], header[15]]);
    let fields = addresses(
        &record[HEADER..],
        u8::try_from(bits).map_err(|_| InvalidData)?,
    )?;
    if flags & (UP | EXCLUDED) != UP {
        return Ok(None);
    }
    let index = u16::from_ne_bytes([header[4], header[5]]);
    let Some(dst) = address(fields[0].ok_or(InvalidData)?, index)? else {
        return Ok(None);
    };
    if !dst.is_unspecified() || !default_mask(fields[2], dst)? {
        return Ok(None);
    }
    if index == 0 {
        return Err(InvalidData.into());
    }
    let gateway = if flags & GATEWAY != 0 {
        let hop = address(fields[1].ok_or(InvalidData)?, index)?.ok_or(InvalidData)?;
        if hop.is_ipv4() != dst.is_ipv4() {
            return Err(InvalidData.into());
        }
        hop
    } else {
        dst
    };
    Ok(Some((index.into(), gateway)))
}

fn addresses(mut raw: &[u8], bits: u8) -> io::Result<[Option<&[u8]>; 8]> {
    let mut slots = [None; 8];
    for (bit, slot) in slots.iter_mut().enumerate() {
        if bits & (1 << bit) == 0 {
            continue;
        }
        let size = usize::from(*raw.first().ok_or(InvalidData)?);
        // Even a zero-length mask occupies one 32-bit word on Darwin.
        let padded = size.max(1).next_multiple_of(4);
        let (field, tail) = raw.split_at_checked(padded).ok_or(InvalidData)?;
        *slot = Some(&field[..size]);
        raw = tail;
    }
    if !raw.is_empty() {
        return Err(InvalidData.into());
    }
    Ok(slots)
}

fn address(raw: &[u8], index: u16) -> io::Result<Option<IpAddr>> {
    match i32::from(*raw.get(1).ok_or(InvalidData)?) {
        libc::AF_INET if raw.len() == size_of::<libc::sockaddr_in>() => {
            Ok(Some(Ipv4Addr::new(raw[4], raw[5], raw[6], raw[7]).into()))
        }
        libc::AF_INET6 if raw.len() == size_of::<libc::sockaddr_in6>() => {
            let mut ip = [0; 16];
            ip.copy_from_slice(&raw[8..24]);
            if Ipv6Addr::from(ip).is_unicast_link_local() {
                // Darwin may embed an interface scope in the second word.
                let scope = u16::from_be_bytes([ip[2], ip[3]]);
                let explicit = u32::from_ne_bytes([raw[24], raw[25], raw[26], raw[27]]);
                if (scope != 0 && scope != index) || (explicit != 0 && explicit != u32::from(index))
                {
                    return Err(InvalidData.into());
                }
                ip[2..4].fill(0);
            }
            Ok(Some(Ipv6Addr::from(ip).into()))
        }
        libc::AF_INET | libc::AF_INET6 => Err(InvalidData.into()),
        _ => Ok(None),
    }
}

fn default_mask(mask: Option<&[u8]>, dst: IpAddr) -> io::Result<bool> {
    let Some(mask) = mask else { return Ok(false) };
    if mask.is_empty() {
        return Ok(true);
    }
    let (family, start, end, limit) = if dst.is_ipv4() {
        (libc::AF_INET, 4, 8, size_of::<libc::sockaddr_in>())
    } else {
        (libc::AF_INET6, 8, 24, size_of::<libc::sockaddr_in6>())
    };
    let actual = i32::from(*mask.get(1).ok_or(InvalidData)?);
    if mask.len() > limit || (actual != libc::AF_UNSPEC && actual != family) {
        return Err(InvalidData.into());
    }
    // Compact masks omit trailing zeroes and can omit the family.
    Ok(mask.iter().take(end).skip(start).all(|&byte| byte == 0))
}
