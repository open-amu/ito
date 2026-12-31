//! Only a current, authorized probe can supply the profile's DHT route.

#[cfg(test)]
mod tests;

mod contacts;
use super::BootstrapDns;
pub(crate) use contacts::Bootstrap;
use ito_domain::AddressScope;
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::{Duration, Instant},
};

/// The cached addresses carry no authority. Check the exact route and
/// the caller's grant together under exclusive handoff before installation.
pub(crate) struct BootstrapRoute {
    local: IpAddr,
    nodes: Vec<SocketAddr>,
    limit: usize,
}

impl BootstrapRoute {
    pub(crate) fn local(&self) -> IpAddr {
        self.local
    }

    pub(crate) fn nodes(&self, dual: bool) -> &[SocketAddr] {
        if dual {
            &self.nodes[..self.limit]
        } else {
            &self.nodes
        }
    }
}

/// One open profile owns one result and caller per family per generation.
/// Refresh detaches a pending caller. Its weak reservation expires on
/// return or unwind. This probe owns no DNS worker or persistent socket.
pub(crate) struct Probe {
    ipv6: bool,
    enabled: bool,
    nodes: Bootstrap,
    resolver: BootstrapDns,
    resolution: Mutex<Resolution>,
}

enum Resolution {
    Idle,
    Pending(Weak<()>),
    Retry { since: Instant, first: usize },
    Ready(Arc<BootstrapRoute>),
}

impl Probe {
    pub(crate) fn new(ipv6: bool, nodes: Bootstrap, resolver: BootstrapDns) -> Self {
        Self {
            ipv6,
            enabled: nodes.count(ipv6, &resolver) != 0,
            nodes,
            resolver,
            resolution: Mutex::new(Resolution::Idle),
        }
    }

    fn resolution(&self) -> MutexGuard<'_, Resolution> {
        self.resolution
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn refresh(&self) {
        *self.resolution() = Resolution::Idle;
    }

    pub(crate) fn current(&self, route: &Arc<BootstrapRoute>) -> bool {
        matches!(&*self.resolution(), Resolution::Ready(r) if Arc::ptr_eq(r, route))
    }

    pub(crate) fn invalidate(&self, route: &Arc<BootstrapRoute>) {
        let mut resolution = self.resolution();
        if matches!(&*resolution, Resolution::Ready(r) if Arc::ptr_eq(r, route)) {
            *resolution = Resolution::Idle;
        }
    }

    pub(crate) fn resolve(&self, current: impl Fn() -> bool) -> Option<Arc<BootstrapRoute>> {
        self.resolve_with(Instant::now(), current, |peer| {
            // Ask the OS for its source address without sending a datagram.
            let source = match peer {
                SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
                SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
            };
            let socket = UdpSocket::bind((source, 0)).ok()?;
            socket.connect(peer).ok()?;
            Some(socket.local_addr().ok()?.ip())
        })
    }

    fn resolve_with(
        &self,
        now: Instant,
        current: impl Fn() -> bool,
        probe: impl Fn(SocketAddr) -> Option<IpAddr>,
    ) -> Option<Arc<BootstrapRoute>> {
        self.enabled.then_some(())?;
        current().then_some(())?;
        let (_owner, ticket, first) = {
            let mut resolution = self.resolution();
            let first = match &*resolution {
                Resolution::Ready(route) => return Some(route.clone()),
                Resolution::Pending(pending) if pending.upgrade().is_some() => return None,
                Resolution::Idle | Resolution::Pending(_) => 0,
                Resolution::Retry { since, first } => {
                    if now.saturating_duration_since(*since) < Duration::from_secs(1) {
                        return None;
                    }
                    *first
                }
            };
            let owner = Arc::new(());
            let ticket = Arc::downgrade(&owner);
            *resolution = Resolution::Pending(ticket.clone());
            (owner, ticket, first)
        };
        let mine = |r: &Resolution| matches!(r, Resolution::Pending(p) if p.ptr_eq(&ticket));
        let active = || (current() && mine(&self.resolution())).then_some(());
        let mut nodes = self
            .nodes
            .contacts(self.ipv6, first, active, &self.resolver)?;
        for index in 0..nodes.len() {
            active()?;
            let Some(local) = probe(nodes[index]) else {
                continue;
            };
            if local.is_ipv6() != self.ipv6 || !eligible(local) {
                continue;
            }
            let limit = self.nodes.limit(self.ipv6, &self.resolver).min(nodes.len());
            if index >= limit {
                nodes.swap(0, index);
            }
            current().then_some(())?;
            let mut resolution = self.resolution();
            mine(&resolution).then_some(())?;
            let route = Arc::new(BootstrapRoute {
                local,
                nodes,
                limit,
            });
            *resolution = Resolution::Ready(route.clone());
            return Some(route);
        }
        let mut resolution = self.resolution();
        if mine(&resolution) {
            *resolution = Resolution::Retry {
                since: now,
                first: self.nodes.next(first),
            };
        }
        None
    }
}

fn eligible(local: IpAddr) -> bool {
    match local {
        IpAddr::V4(_) => matches!(
            AddressScope::classify(local),
            AddressScope::Global | AddressScope::Private | AddressScope::Shared
        ),
        IpAddr::V6(address) => {
            address.to_ipv4_mapped().is_none()
                && AddressScope::classify(local) == AddressScope::Global
        }
    }
}
