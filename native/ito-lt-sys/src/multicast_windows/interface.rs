//! Re-resolve the granted address from a fresh IP Helper snapshot. A bound
//! socket alone cannot prove that the address has stayed on the same link.

use std::{io, net::Ipv4Addr, num::NonZeroU32, ptr, slice};
use windows_sys::Win32::{
    NetworkManagement::IpHelper::{
        FreeMibTable, GetUnicastIpAddressTable, MIB_UNICASTIPADDRESS_ROW,
    },
    Networking::WinSock::{AF_INET, IN_ADDR, IpDadStatePreferred},
};

pub(super) fn ipv4(address: IN_ADDR) -> Ipv4Addr {
    // SAFETY: Both views of this Winsock union cover the same four network-order bytes.
    Ipv4Addr::from(unsafe { address.S_un.S_addr }.to_ne_bytes())
}

fn resolve(rows: &[MIB_UNICASTIPADDRESS_ROW], local: Ipv4Addr) -> Option<NonZeroU32> {
    let mut matches = rows.iter().filter(|row| {
        // SAFETY: IP Helper returned the IPv4 table. Check the common family field
        // before selecting the IPv4 arm of the address union.
        unsafe {
            row.DadState == IpDadStatePreferred
                && row.Address.si_family == AF_INET
                && ipv4(row.Address.Ipv4.sin_addr) == local
        }
    });
    let index = NonZeroU32::new(matches.next()?.InterfaceIndex)?;
    matches.next().is_none().then_some(index)
}

pub(super) fn index(local: Ipv4Addr) -> io::Result<NonZeroU32> {
    let mut table = ptr::null_mut();
    // SAFETY: The output slot is writable for the call. Success transfers one
    // allocated table to this function, released below before returning.
    let error = unsafe { GetUnicastIpAddressTable(AF_INET, &mut table) };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    if table.is_null() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // SAFETY: IP Helper guarantees NumEntries consecutive rows in this allocation.
    // Use the actual offset of its variable tail, including platform padding.
    let index = unsafe {
        let first = (&raw const (*table).Table).cast::<MIB_UNICASTIPADDRESS_ROW>();
        let rows = slice::from_raw_parts(first, (*table).NumEntries as usize);
        let result = resolve(rows, local);
        FreeMibTable(table.cast());
        result
    };
    index.ok_or_else(|| io::ErrorKind::AddrNotAvailable.into())
}

#[cfg(test)]
mod tests;
