//! One owner drives a family at a time. Hand off the entire state so even
//! opening and joining a native session never hold the handoff mutex.

mod family;
#[cfg(test)]
mod tests;
mod wire;

use super::{DriverError, Result};
use family::Family;
use ito_lt_sys::{DiscoveryReply, ListenerPolicy, NativeError};
use std::{
    collections::VecDeque,
    net::{IpAddr, SocketAddr},
    num::NonZeroU16,
    sync::{Arc, Condvar, Mutex, PoisonError},
    time::{Duration, Instant},
};
use wire::{NativeResult, Wire};

type Topic = [u8; 20];
type Query = (Topic, Option<NonZeroU16>);
type Endpoint = (IpAddr, Vec<SocketAddr>);
// Eight copied pages per topic, shared by subscribers to the same hash.
const PAGES: usize = 8;

/// State of the authorized DHT service. This is independent of TCP and PEX.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DhtStatus {
    /// No usable local route yet, or still bootstrapping.
    Waiting,
    /// The routing table is ready for queries. Peers may still be absent.
    Active,
    /// No authorized family could service lookups on the last attempt.
    Failed,
}

/// Per profile and family. The first subscriber may open one socket.
/// No background runner. The last withdrawal joins the worker synchronously.
#[derive(Clone)]
pub(crate) struct Service(Arc<Handoff>);

/// One non-clonable registration, held by the transfer owner. Its inbox
/// is discarded on withdrawal. Drop also fences the last native lookup.
pub(crate) struct Permit {
    service: Service,
    state: Subscription,
}

enum Subscription {
    Held(Arc<()>),
    Returned(Result<()>),
}

struct Handoff {
    state: Mutex<Slot>,
    available: Condvar,
}

struct Slot {
    owner: Option<Family>,
    // New polls yield to pending withdrawals, including on a busy service.
    waiting: usize,
    generation: u64,
    health: Option<DhtStatus>,
    subscribed: bool,
}

impl Default for Service {
    fn default() -> Self {
        Self::new(wire::open)
    }
}

impl Service {
    fn new(
        open: impl Fn(IpAddr, &[SocketAddr]) -> NativeResult<Box<dyn Wire>> + Send + 'static,
    ) -> Self {
        Self(Arc::new(Handoff {
            state: Mutex::new(Slot {
                owner: Some(Family::new(Box::new(open))),
                waiting: 0,
                generation: 0,
                health: Some(DhtStatus::Waiting),
                subscribed: false,
            }),
            available: Condvar::new(),
        }))
    }

    pub(super) fn status(&self) -> Option<DhtStatus> {
        let slot = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
        slot.subscribed
            .then_some(slot.health.unwrap_or(DhtStatus::Failed))
    }

    pub(crate) fn replace(&self, endpoint: Option<Endpoint>) -> Result<()> {
        self.0.run(true, |owner| owner.replace(endpoint))
    }

    pub(crate) fn acquire(&self, topic: Topic) -> Result<Permit> {
        let key = Arc::new(());
        self.0.run(true, |owner| owner.add(topic, key.clone()))?;
        Ok(Permit {
            service: self.clone(),
            state: Subscription::Held(key),
        })
    }

    pub(crate) fn generation(&self) -> u64 {
        self.0
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .generation
    }
}

impl Permit {
    pub(crate) fn generation(&self) -> u64 {
        self.service.generation()
    }

    pub(crate) fn health(&self) -> DhtStatus {
        self.status().unwrap_or(DhtStatus::Failed)
    }

    pub(crate) fn confirmed(&self) -> bool {
        matches!(self.state, Subscription::Held(_)) && self.status().is_some()
    }

    fn status(&self) -> Option<DhtStatus> {
        self.service
            .0
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .health
    }

    #[cfg(test)]
    pub(super) fn poll(&self) -> Result<Vec<SocketAddr>> {
        self.poll_at(Instant::now())
    }

    #[cfg(test)]
    fn poll_at(&self, now: Instant) -> Result<Vec<SocketAddr>> {
        Ok(self
            .collect_at(now, None)?
            .map_or_else(Vec::new, |(_, peers)| peers))
    }

    // Fence every previous port before the listener itself can change.
    pub(crate) fn unpublish(&self) -> Result<()> {
        match &self.state {
            Subscription::Held(key) => self.service.0.run(true, |owner| owner.unpublish(key)),
            Subscription::Returned(result) => *result,
        }
    }

    // Tag the page in the same owner turn that produced it. A simultaneous
    // replacement must not give an old page the new generation.
    pub(crate) fn collect_at(
        &self,
        now: Instant,
        listener: Option<ListenerPolicy>,
    ) -> Result<Option<(u64, Vec<SocketAddr>)>> {
        match &self.state {
            Subscription::Held(key) => self.service.0.run(false, |owner| {
                let peers = owner.poll(key, now, listener)?;
                Ok(Some((owner.generation(), peers)))
            }),
            Subscription::Returned(result) => result.and(Err(DriverError::Closed)),
        }
    }

    fn withdraw(&mut self) -> Result<()> {
        let result = match &self.state {
            Subscription::Held(key) => self.service.0.run(true, |owner| owner.remove(key)),
            Subscription::Returned(result) => return *result,
        };
        self.state = Subscription::Returned(result);
        result
    }

    pub(crate) fn close(mut self) -> Result<()> {
        self.withdraw()
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        let _ = self.withdraw();
    }
}

impl Handoff {
    fn run<T: Default>(
        &self,
        wait: bool,
        work: impl FnOnce(&mut Family) -> Result<T>,
    ) -> Result<T> {
        let mut slot = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !wait && (slot.waiting != 0 || slot.owner.is_none()) {
            return Ok(T::default());
        }
        if slot.owner.is_none() {
            slot.waiting = slot.waiting.checked_add(1).ok_or(DriverError::Pending)?;
            slot = self
                .available
                .wait_while(slot, |s| s.owner.is_none())
                .unwrap_or_else(PoisonError::into_inner);
            slot.waiting = slot.waiting.checked_sub(1).ok_or(DriverError::Native)?;
        }
        let owner = slot.owner.take().ok_or(DriverError::Native)?;
        drop(slot);
        let mut turn = Turn {
            handoff: self,
            owner: Some(owner),
            finished: false,
        };
        let result = work(turn.owner.as_mut().ok_or(DriverError::Native)?);
        turn.finished = true;
        result
    }
}

struct Turn<'a> {
    handoff: &'a Handoff,
    owner: Option<Family>,
    // A permit can be returned during a transfer's own unwinding.
    // Invalidate only an interrupted turn on the shared UDP owner.
    finished: bool,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        if let Some(mut owner) = self.owner.take() {
            if !self.finished {
                owner.abandon();
            }
            let mut slot = self
                .handoff
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            slot.subscribed = owner.subscribed();
            slot.health = owner.confirmed().ok().map(|()| owner.health());
            slot.generation = owner.generation();
            slot.owner = Some(owner);
            self.handoff.available.notify_all();
        }
    }
}
