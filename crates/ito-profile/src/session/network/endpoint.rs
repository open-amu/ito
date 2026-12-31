//! A default route can select an interface, never an additional
//! address from another interface or permission to contact a gateway.

#[cfg(test)]
mod tests;

use ito_libtorrent::ListenerConfig;
use ito_network_sys::NetworkSurvey;
use std::{collections::BTreeMap, net::IpAddr, num::NonZeroU32};

pub(super) fn select(survey: &NetworkSurvey, port: u16, ipv6: bool) -> Option<ListenerConfig> {
    let addresses = survey
        .addresses()
        .iter()
        .map(|a| (a.index(), a.address(), a.up()));
    let routes = survey.routes().iter().map(|r| (r.index(), r.gateway()));
    from_rows(addresses, routes, port, ipv6)
}

fn from_rows(
    addresses: impl IntoIterator<Item = (NonZeroU32, IpAddr, bool)>,
    routes: impl IntoIterator<Item = (NonZeroU32, IpAddr)>,
    port: u16,
    ipv6: bool,
) -> Option<ListenerConfig> {
    // The survey carries no metrics to disambiguate competing defaults.
    // An unspecified next hop still identifies an on-link default.
    let mut route4 = None;
    let mut route6 = None;
    for (index, gateway) in routes {
        let target = match gateway {
            IpAddr::V4(_) => &mut route4,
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
    for (index, address, up) in addresses {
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
    let listener = ListenerConfig::new(local, index, port).ok()?;
    match v6 {
        Some(ip) => listener.with_ipv6(ip).ok(),
        None => Some(listener),
    }
}
