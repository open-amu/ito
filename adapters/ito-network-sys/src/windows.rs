//! IP Helper tables include on-link default routes, even when the list of
//! configured gateways is empty. Keep each family's own interface index.

mod tables;
#[cfg(test)]
mod tests;

use crate::{MAX_BYTES, MAX_RECORDS, NetworkSurvey};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    io::{self, ErrorKind::InvalidData},
    net::IpAddr,
};
use windows_sys::Win32::{
    NetworkManagement::{
        IpHelper::{MIB_IF_ROW2, MIB_IPFORWARD_ROW2 as Route, MIB_UNICASTIPADDRESS_ROW as Address},
        Ndis::{IfOperStatusUp, NET_LUID_LH},
    },
    Networking::WinSock::{AF_INET, AF_INET6, IpDadStatePreferred, SOCKADDR_INET},
};

#[cfg(windows)]
pub(super) fn sample(survey: &mut NetworkSurvey) -> io::Result<()> {
    let mut links = Interfaces::default();
    tables::addresses(|row| links.address(survey, row, tables::interface))?;
    tables::routes(|row| links.route(survey, row, tables::interface))
}

// Check the offset as well as the count. The first C row may need padding
// after NumEntries, and the table can be empty.
fn count<T>(entries: u32, offset: usize) -> io::Result<usize> {
    let count = usize::try_from(entries).map_err(|_| InvalidData)?;
    if count > MAX_RECORDS
        || size_of::<T>()
            .checked_mul(count)
            .and_then(|bytes| offset.checked_add(bytes))
            .is_none_or(|end| end > MAX_BYTES)
    {
        return Err(InvalidData.into());
    }
    Ok(count)
}

#[expect(unsafe_code, reason = "read the opaque interface identifier")]
fn identity(luid: NET_LUID_LH) -> u64 {
    // SAFETY: The IP Helper rows and the fixtures supply the full LUID.
    unsafe { luid.Value }
}

// A Windows SCOPE_ID packs the level above a 28-bit zone. Only the
// link-local zone identifies an interface. Zero leaves it to the row.
fn scoped(ip: IpAddr, scope: u32, index: u32) -> io::Result<IpAddr> {
    let zone = scope & 0x0fff_ffff;
    if matches!(ip, IpAddr::V6(v6) if v6.is_unicast_link_local()) && zone != 0 && zone != index {
        return Err(InvalidData.into());
    }
    Ok(ip)
}

#[expect(unsafe_code, reason = "select the active SOCKADDR_INET member")]
fn ip(raw: &SOCKADDR_INET, index: u32) -> io::Result<IpAddr> {
    // SAFETY: IP Helper and the fixtures initialize the address for the
    // indicated family. Both variants begin with that same discriminator.
    unsafe {
        match raw.si_family {
            AF_INET => Ok(raw.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes().into()),
            AF_INET6 => scoped(
                raw.Ipv6.sin6_addr.u.Byte.into(),
                raw.Ipv6.Anonymous.sin6_scope_id,
                index,
            ),
            _ => Err(InvalidData.into()),
        }
    }
}

/// One lookup per distinct index in the two bounded tables. Never join
/// across index reuse or infer one family's index from the other's LUID.
#[derive(Default)]
struct Interfaces(BTreeMap<u32, (u64, bool)>);

impl Interfaces {
    fn up(
        &mut self,
        index: u32,
        luid: NET_LUID_LH,
        lookup: impl FnOnce(u32) -> io::Result<MIB_IF_ROW2>,
    ) -> io::Result<bool> {
        if index == 0 || identity(luid) == 0 {
            return Err(InvalidData.into());
        }
        let (owner, up) = *match self.0.entry(index) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let link = lookup(index)?;
                if link.InterfaceIndex != index {
                    return Err(InvalidData.into());
                }
                entry.insert((
                    identity(link.InterfaceLuid),
                    link.OperStatus == IfOperStatusUp,
                ))
            }
        };
        if owner != identity(luid) {
            return Err(InvalidData.into());
        }
        Ok(up)
    }

    fn address(
        &mut self,
        survey: &mut NetworkSurvey,
        row: &Address,
        lookup: impl FnOnce(u32) -> io::Result<MIB_IF_ROW2>,
    ) -> io::Result<()> {
        let index = row.InterfaceIndex;
        let address = ip(&row.Address, index)?;
        if address.is_ipv6() {
            // SAFETY: IP Helper initializes the IPv6 scope as a packed u32.
            #[expect(unsafe_code, reason = "read the assignment's separate zone")]
            let scope = unsafe { row.ScopeId.Anonymous.Value };
            scoped(address, scope, index)?;
        }
        let up = self.up(index, row.InterfaceLuid, lookup)?
            && row.DadState == IpDadStatePreferred
            && !row.SkipAsSource
            && row.ValidLifetime > 0
            && row.PreferredLifetime > 0;
        survey.address(index, address, row.OnLinkPrefixLength, up)
    }

    fn route(
        &mut self,
        survey: &mut NetworkSurvey,
        row: &Route,
        lookup: impl FnOnce(u32) -> io::Result<MIB_IF_ROW2>,
    ) -> io::Result<()> {
        if row.DestinationPrefix.PrefixLength != 0 || (!row.Immortal && row.ValidLifetime == 0) {
            return Ok(());
        }
        let destination = ip(&row.DestinationPrefix.Prefix, row.InterfaceIndex)?;
        let gateway = ip(&row.NextHop, row.InterfaceIndex)?;
        if !destination.is_unspecified() || destination.is_ipv4() != gateway.is_ipv4() {
            return Err(InvalidData.into());
        }
        self.up(row.InterfaceIndex, row.InterfaceLuid, lookup)?;
        survey.route(row.InterfaceIndex, gateway)
    }
}
