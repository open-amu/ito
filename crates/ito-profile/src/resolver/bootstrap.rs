//! Only a current, authorized probe can supply the profile's DHT route.

#[cfg(test)]
mod tests;

mod contacts;
use crate::Resolver;
pub(crate) use contacts::Bootstrap;
use ito_domain::AddressScope;
use std::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::{Duration, Instant},
};

/// The cached addresses carry no authority. Check the exact route and
/// the caller's grant together under exclusive handoff before installation.
pub(crate) struct BootstrapRoute {
    local: Ipv4Addr,
    nodes: Vec<SocketAddrV4>,
}

impl BootstrapRoute {
    pub(crate) fn local(&self) -> Ipv4Addr {
        self.local
    }

    pub(crate) fn nodes(&self) -> &[SocketAddrV4] {
        &self.nodes
    }
}

/// One open profile owns one result and one caller at most per generation.
/// Refresh detaches a pending caller. Its weak reservation expires on
/// return or unwind. This probe owns no DNS worker or persistent socket.
pub(crate) struct Probe {
    nodes: Bootstrap,
    resolver: Arc<dyn Resolver>,
    resolution: Mutex<Resolution>,
}

enum Resolution {
    Idle,
    Pending(Weak<()>),
    Retry { since: Instant, first: usize },
    Ready(Arc<BootstrapRoute>),
}

impl Probe {
    pub(crate) fn new(nodes: Bootstrap, resolver: Arc<dyn Resolver>) -> Self {
        Self {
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
            let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
            socket.connect(peer).ok()?;
            let SocketAddr::V4(local) = socket.local_addr().ok()? else {
                return None;
            };
            Some(*local.ip())
        })
    }

    fn resolve_with(
        &self,
        now: Instant,
        current: impl Fn() -> bool,
        probe: impl Fn(SocketAddrV4) -> Option<Ipv4Addr>,
    ) -> Option<Arc<BootstrapRoute>> {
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
        let nodes = self.nodes.contacts(first, active, &*self.resolver)?;
        for &peer in &nodes {
            active()?;
            let Some(local) = probe(peer) else { continue };
            if !matches!(
                AddressScope::classify(local.into()),
                AddressScope::Global | AddressScope::Private | AddressScope::Shared
            ) {
                continue;
            }
            current().then_some(())?;
            let mut resolution = self.resolution();
            mine(&resolution).then_some(())?;
            let route = Arc::new(BootstrapRoute { local, nodes });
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
