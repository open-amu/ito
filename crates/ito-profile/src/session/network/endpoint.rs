//! Select the listener first. A mapping request can only narrow the
//! gateway to one next hop on that same link, never move the listener.

#[cfg(test)]
mod tests;

use ito_libtorrent::ListenerConfig;
use ito_network_sys::NetworkSurvey;
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr},
    num::NonZeroU32,
};

pub(super) fn select(
    survey: &NetworkSurvey,
    port: u16,
    ipv6: bool,
    mapping: bool,
) -> Option<ListenerConfig> {
    let addresses = survey
        .addresses()
        .iter()
        .map(|a| (a.index(), a.address(), a.prefix(), a.up()));
    let routes = survey.routes().iter().map(|r| (r.index(), r.gateway()));
    from_rows(addresses, routes, port, ipv6, mapping)
}

fn from_rows(
    addresses: impl IntoIterator<Item = (NonZeroU32, IpAddr, u8, bool)> + Clone,
    routes: impl IntoIterator<Item = (NonZeroU32, IpAddr)>,
    port: u16,
    ipv6: bool,
    mut mapping: bool,
) -> Option<ListenerConfig> {
    // The survey carries no metrics to disambiguate competing defaults.
    // An unspecified next hop still identifies an on-link default.
    let mut route4 = None;
    let mut route6 = None;
    let mut next_hop = None;
    for (index, gateway) in routes {
        let target = match gateway {
            IpAddr::V4(ip) => {
                if next_hop.replace(ip).is_some_and(|prior| prior != ip) {
                    mapping = false;
                }
                &mut route4
            }
            IpAddr::V6(_) if ipv6 => &mut route6,
            IpAddr::V6(_) => continue,
        };
        if target.replace(index).is_some_and(|prior| prior != index) {
            return None;
        }
    }

    // NetworkSurvey bounds each table at 4,096 rows. Keep a single
    // ordered index so a second active owner cannot hide at the end.
    let mut owners = BTreeMap::new();
    let mut selected = None;
    for (index, address, _, up) in addresses.clone() {
        if !up {
            continue;
        }
        let route = match address {
            IpAddr::V4(ip) if ListenerConfig::new(ip, index, port).is_ok() => route4,
            IpAddr::V6(ip) if ipv6 && ListenerConfig::new_ipv6(ip, index, port).is_ok() => route6,
            IpAddr::V4(_) | IpAddr::V6(_) => continue,
        };
        if owners
            .insert(address, index)
            .is_some_and(|prior| prior != index)
        {
            return None;
        }
        // Without a default every eligible address must agree. A lost
        // default cannot redirect the listener to an unrelated link.
        if (route4.is_some() || route6.is_some()) && route != Some(index) {
            continue;
        }
        if selected.replace(index).is_some_and(|prior| prior != index) {
            return None;
        }
    }

    let index = selected?;
    let mut v4 = None;
    let mut v6 = None;
    for (address, owner) in owners {
        if owner != index {
            continue;
        }
        // Numeric order is stable across snapshots. Add another family
        // on this link only if its own default does not point elsewhere.
        match address {
            IpAddr::V4(ip) if route4.is_none_or(|r| r == index) => {
                v4.get_or_insert(ip);
            }
            IpAddr::V6(ip) if route6.is_none_or(|r| r == index) => {
                v6.get_or_insert(ip);
            }
            IpAddr::V4(_) | IpAddr::V6(_) => {}
        }
    }
    let Some(local) = v4 else {
        return ListenerConfig::new_ipv6(v6?, index, port).ok();
    };
    let mut listener = ListenerConfig::new(local, index, port).ok()?;
    if let Some(ip) = v6 {
        listener = listener.with_ipv6(ip).ok()?;
    }
    if mapping
        && let Some(gateway) = next_hop
        && same_link(addresses, index, local, gateway)
        && let Ok(mapped) = listener.clone().with_mapping(gateway)
    {
        return Some(mapped);
    }
    Some(listener)
}

// The UDP source binds an address, not a device. A second interface
// covering the gateway leaves the actual outgoing link ambiguous.
fn same_link(
    addresses: impl IntoIterator<Item = (NonZeroU32, IpAddr, u8, bool)>,
    index: NonZeroU32,
    local: Ipv4Addr,
    gateway: Ipv4Addr,
) -> bool {
    let mut prefix = None;
    for (owner, address, bits, up) in addresses {
        // An alias excluded from source selection can still receive local traffic.
        if address == IpAddr::V4(gateway) {
            return false;
        }
        let (IpAddr::V4(ip), true) = (address, up) else {
            continue;
        };
        let shared = (ip.to_bits() ^ gateway.to_bits()).leading_zeros();
        if ip != local && shared < u32::from(bits) {
            continue;
        }
        if owner != index || prefix.replace(bits).is_some_and(|prior| prior != bits) {
            return false;
        }
    }
    let Some(bits @ 1..=30) = prefix else {
        return false;
    };
    let host = u32::MAX >> bits;
    let first = local.to_bits() & !host;
    let last = local.to_bits() | host;
    [local, gateway]
        .into_iter()
        .all(|ip| first < ip.to_bits() && ip.to_bits() < last)
}
