//! Validate a complete numeric bootstrap snapshot before disturbing any
//! existing worker. Only the affected family joins on replacement.

use super::{
    DhtStatus, DiscoveryConfig, DriverError, IpAddr, MAX_DHT_BOOTSTRAP, Result, Service,
    SocketAddr, Table,
};

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

impl DiscoveryConfig {
    /// Reserve the combined bootstrap budget for two independently
    /// authorized families. Only a live permit starts a worker.
    pub fn pending() -> Self {
        Self {
            allocation: Some(Arc::new(AtomicUsize::new(0))),
            families: [false, true]
                .map(|ipv6| Table {
                    ipv6,
                    local: None,
                    nodes: 0,
                    service: Service::default(),
                })
                .into(),
        }
    }

    /// A shared observation conveys no per-task authority. None before
    /// the first grant or after the last one, even with a numeric route.
    pub fn family_status(&self, ipv6: bool) -> Option<DhtStatus> {
        self.families
            .iter()
            .find(|family| family.ipv6 == ipv6)
            .and_then(|family| family.service.status())
    }

    /// Replace the current routes of [Self::pending]. Omitting a family
    /// withdraws its socket but keeps the subscriptions and TCP peers.
    pub fn update(&self, routes: &[(IpAddr, &[SocketAddr])]) -> Result<()> {
        let [four, six] = self.families.as_slice() else {
            return Err(DriverError::Invalid);
        };
        let allocation = self.allocation.as_ref().ok_or(DriverError::Invalid)?;
        if routes.len() > 2 {
            return Err(DriverError::Invalid);
        }
        let mut budget = MAX_DHT_BOOTSTRAP;
        let mut next = [None, None];
        for &(local, nodes) in routes {
            let entry = &mut next[usize::from(local.is_ipv6())];
            if entry.is_some() || nodes.len() > budget {
                return Err(DriverError::Invalid);
            }
            Self::validate(local, nodes)?;
            budget -= nodes.len();
            *entry = Some((local, nodes.to_vec()));
        }
        let [a, b] = next;
        // The numeric routes are cloned across registrations. Reserve
        // their shared quota without holding a lock over a native join.
        // Shrink before growing so the intermediate pair also fits.
        let count = a.as_ref().map_or(0, |(_, nodes)| nodes.len());
        const LOST: usize = MAX_DHT_BOOTSTRAP + 1;
        let prior = allocation.load(Ordering::Acquire);
        if prior == LOST {
            return Err(DriverError::Native);
        }
        if prior == usize::MAX
            || allocation
                .compare_exchange(prior, usize::MAX, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return Err(DriverError::Pending);
        }
        let result = if count <= prior {
            four.service
                .replace(a)
                .and_then(|()| six.service.replace(b))
        } else {
            six.service
                .replace(b)
                .and_then(|()| four.service.replace(a))
        };
        if result.is_err() {
            // An unconfirmed family can no longer admit work. Still
            // withdraw the other socket and never reassign its quota.
            let _ = four.service.replace(None);
            let _ = six.service.replace(None);
            allocation.store(LOST, Ordering::Release);
            return result;
        }
        allocation.store(count, Ordering::Release);
        Ok(())
    }
}
