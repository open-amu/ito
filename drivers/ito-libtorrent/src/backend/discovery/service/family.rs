//! A socket failure clears queued suggestions across the family. Routes
//! keep their subscriptions while the next owner attempts a fresh bind.

use super::*;
use ito_lt_sys::MAX_DHT_TOPICS;
use std::collections::BTreeMap;

const _: () = assert!(ito_domain::Session::MAX_DOWNLOADS.get() as usize <= MAX_DHT_TOPICS);

type Open = dyn Fn(IpAddr, &[SocketAddr]) -> NativeResult<Box<dyn Wire>> + Send;

pub(super) struct Family {
    open: Box<Open>,
    endpoint: Option<Endpoint>,
    generation: u64,
    phase: Phase,
    subscribers: Vec<Inbox>,
}

enum Phase {
    Idle,
    Bound {
        wire: Box<dyn Wire>,
        issued: BTreeMap<Query, Instant>,
        ready: bool,
    },
    Retry(Instant),
    Unconfirmed,
}

struct Inbox {
    key: Arc<()>,
    topic: Topic,
    advertised: Option<NonZeroU16>,
    pages: VecDeque<Arc<[SocketAddr]>>,
}

impl Family {
    pub(super) fn new(open: Box<Open>) -> Self {
        Self {
            open,
            endpoint: None,
            generation: 0,
            phase: Phase::Idle,
            subscribers: Vec::new(),
        }
    }

    pub(super) fn subscribed(&self) -> bool {
        !self.subscribers.is_empty()
    }

    pub(super) fn health(&self) -> DhtStatus {
        match self.phase {
            Phase::Idle | Phase::Bound { ready: false, .. } => DhtStatus::Waiting,
            Phase::Bound { ready: true, .. } => DhtStatus::Active,
            Phase::Retry(_) | Phase::Unconfirmed => DhtStatus::Failed,
        }
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn replace(&mut self, endpoint: Option<Endpoint>) -> Result<()> {
        if self.endpoint != endpoint {
            self.reset(Phase::Idle)?;
            self.endpoint = endpoint;
        }
        self.start(Instant::now())
    }

    pub(super) fn add(&mut self, topic: Topic, key: Arc<()>) -> Result<()> {
        if topic == [0; 20] {
            return Err(DriverError::Invalid);
        }
        if self.subscribers.len() >= usize::from(ito_domain::Session::MAX_DOWNLOADS.get()) {
            return Err(DriverError::Pending);
        }
        self.subscribers.push(Inbox {
            key,
            topic,
            advertised: None,
            pages: VecDeque::new(),
        });
        self.start(Instant::now()).inspect_err(|_| {
            self.subscribers.pop();
        })
    }

    pub(super) fn remove(&mut self, key: &Arc<()>) -> Result<()> {
        let index = self.index(key)?;
        let removed = self.subscribers.swap_remove(index);
        if self.subscribers.is_empty() {
            return self.reset(Phase::Idle);
        }
        if let Some(port) = removed.advertised {
            self.release_unused((removed.topic, Some(port)))?;
        }
        self.release_unused((removed.topic, None))
    }

    fn release_unused(&mut self, query: Query) -> Result<()> {
        let held = self
            .subscribers
            .iter()
            .any(|item| item.topic == query.0 && (query.1.is_none() || item.advertised == query.1));
        if !held
            && let Phase::Bound { wire, issued, .. } = &mut self.phase
            && issued.remove(&query).is_some()
            && wire.release(query).is_err()
        {
            // Only joining the whole socket can settle an uncertain release.
            self.reset(Phase::Retry(Instant::now()))?;
        }
        self.confirmed()
    }

    pub(super) fn unpublish(&mut self, key: &Arc<()>) -> Result<()> {
        let index = self.index(key)?;
        let item = &mut self.subscribers[index];
        let topic = item.topic;
        if let Some(port) = item.advertised.take() {
            self.release_unused((topic, Some(port)))?;
        }
        self.confirmed()
    }

    fn index(&self, key: &Arc<()>) -> Result<usize> {
        self.subscribers
            .iter()
            .position(|entry| Arc::ptr_eq(&entry.key, key))
            .ok_or(DriverError::Unauthorized)
    }

    pub(super) fn poll(
        &mut self,
        key: &Arc<()>,
        now: Instant,
        listener: Option<ListenerPolicy>,
    ) -> Result<Vec<SocketAddr>> {
        let index = self.index(key)?;
        self.start(now)?;
        let topic = self.subscribers[index].topic;
        // The UDP worker's own local port is never a transfer port.
        let port = self.endpoint.as_ref().and_then(|(local, _)| {
            let bind = listener?;
            if ito_domain::AddressScope::classify(*local) != ito_domain::AddressScope::Global
                || (*local != bind.endpoint.ip() && Some(*local) != bind.ipv6().map(IpAddr::V6))
            {
                return None;
            }
            NonZeroU16::new(bind.endpoint.port())
        });
        if self.subscribers[index].advertised != port {
            self.unpublish(key)?;
            self.subscribers[index].advertised = port;
        }
        if self.advance(topic, port, now).is_err() {
            self.reset(Phase::Retry(now))?;
        }
        Ok(self.subscribers[index]
            .pages
            .pop_front()
            .map_or_else(Vec::new, |p| p.to_vec()))
    }

    fn advance(
        &mut self,
        topic: Topic,
        port: Option<NonZeroU16>,
        now: Instant,
    ) -> NativeResult<()> {
        let Phase::Bound {
            wire,
            issued,
            ready,
        } = &mut self.phase
        else {
            return Ok(());
        };
        *ready = wire.ready()?;
        if !*ready {
            return Ok(());
        }
        for query in std::iter::once((topic, None)).chain(port.map(|p| (topic, Some(p)))) {
            if issued
                .get(&query)
                .is_some_and(|at| now.saturating_duration_since(*at) < Duration::from_secs(30))
            {
                continue;
            }
            match wire.issue(query) {
                Ok(()) => {
                    issued.insert(query, now);
                }
                Err(NativeError::Busy) => {}
                Err(error) => return Err(error),
            }
        }
        if let Some(reply) = wire.poll()?
            && issued.contains_key(&(reply.topic, None))
        {
            let page: Arc<[SocketAddr]> = reply.peers.into();
            for entry in self
                .subscribers
                .iter_mut()
                .filter(|entry| entry.topic == reply.topic)
            {
                if entry.pages.len() == PAGES {
                    entry.pages.pop_front();
                }
                entry.pages.push_back(page.clone());
            }
        }
        Ok(())
    }

    fn start(&mut self, now: Instant) -> Result<()> {
        match self.phase {
            Phase::Unconfirmed => return Err(DriverError::Native),
            Phase::Bound { .. } => return Ok(()),
            Phase::Retry(at) if now.saturating_duration_since(at) < Duration::from_secs(1) => {
                return Ok(());
            }
            Phase::Idle | Phase::Retry(_) => {}
        }
        let Some((local, nodes)) = &self.endpoint else {
            return Ok(());
        };
        if !self.subscribers.is_empty() {
            self.phase = match (self.open)(*local, nodes) {
                Ok(wire) => Phase::Bound {
                    wire,
                    issued: BTreeMap::new(),
                    ready: false,
                },
                Err(_) => return self.reset(Phase::Retry(now)),
            };
        }
        Ok(())
    }

    pub(super) fn confirmed(&self) -> Result<()> {
        if matches!(self.phase, Phase::Unconfirmed) {
            return Err(DriverError::Native);
        }
        Ok(())
    }

    fn reset(&mut self, next: Phase) -> Result<()> {
        self.confirmed()?;
        if let Phase::Bound { wire, .. } = std::mem::replace(&mut self.phase, Phase::Unconfirmed) {
            wire.close().map_err(|_| DriverError::Native)?;
        }
        self.generation = self.generation.checked_add(1).ok_or(DriverError::Native)?;
        for entry in &mut self.subscribers {
            entry.pages.clear();
            entry.advertised = None;
        }
        self.phase = next;
        Ok(())
    }

    pub(super) fn abandon(&mut self) {
        self.phase = Phase::Unconfirmed;
    }
}
