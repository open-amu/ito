//! A system lookup may never return. Its caller must not wait for it.

mod lookup;
#[cfg(test)]
mod tests;

use crate::{MAX_DNS_ANSWERS, Resolver, SESSIONS, TrackerError};
use ito_ports::sources::MAX_SOURCES;
use ito_tracker::Client;
pub(crate) use lookup::Lookups;
use std::{
    collections::VecDeque,
    net::Ipv4Addr,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

// Each of eight sessions can rotate through two batches of 128 sources,
// one per second. Keep a successful answer across a complete rotation.
const CAPACITY: usize = SESSIONS.get() as usize * 2 * MAX_SOURCES;
const FRESH: Duration = Duration::from_secs(600);
const DEADLINE: Duration = Duration::from_secs(45);

type Reply = Result<Vec<Ipv4Addr>, TrackerError>;
type Answers = Mutex<Option<VecDeque<Record>>>;

struct Record {
    name: Arc<str>,
    completed: Instant,
    reply: Reply,
}

/// One open profile owns at most CAPACITY hostnames and complete replies.
/// Close discards them and refuses publication, including by late workers.
/// A result can outlive one task or route. Using it always requires a
/// fresh authorized announcement. Nothing here holds a network grant,
/// tracker path or profile handle.
pub(crate) struct Cache {
    lookups: Lookups,
    answers: Arc<Answers>,
}

impl Cache {
    pub(crate) fn attach(
        tracker: Client,
        lookups: Lookups,
        supplied: Option<Arc<dyn Resolver>>,
    ) -> (Client, Option<Arc<Self>>) {
        if let Some(resolver) = supplied {
            return (tracker.with_resolver(resolver), None);
        }
        let cache = Arc::new(Self::new(lookups));
        (tracker.with_direct_resolver(cache.clone()), Some(cache))
    }

    fn new(lookups: Lookups) -> Self {
        Self {
            lookups,
            answers: Arc::new(Mutex::new(Some(VecDeque::new()))),
        }
    }

    pub(crate) fn close(&self) {
        self.answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }

    fn lookup_at(
        &self,
        host: &str,
        addresses: &mut [Ipv4Addr; MAX_DNS_ANSWERS],
        now: Instant,
    ) -> Result<usize, TrackerError> {
        // Endpoint has already checked DNS labels. Keep the original
        // spelling for HTTP and TLS and query only the absolute name.
        let mut name = host.trim_end_matches('.').to_ascii_lowercase();
        name.push('.');
        let permit = {
            let mut guard = self.answers.lock().map_err(|_| TrackerError::Unavailable)?;
            let entries = guard.as_mut().ok_or(TrackerError::Cancelled)?;
            if let Some(index) = entries.iter().position(|r| *r.name == name) {
                let record = entries.remove(index).ok_or(TrackerError::Unavailable)?;
                let age = now.saturating_duration_since(record.completed);
                if age < FRESH {
                    // Deliver a temporary failure once. The tracker
                    // scheduler already owns the retry delay for it.
                    let reply = record.reply.as_ref().map_err(|e| *e)?;
                    let count = reply.len();
                    addresses
                        .get_mut(..count)
                        .ok_or(TrackerError::Unavailable)?
                        .copy_from_slice(reply);
                    entries.push_back(record);
                    return Ok(count);
                }
            }
            self.lookups.reserve(name, now)?
        };
        self.lookups
            .start(permit, Arc::downgrade(&self.answers), now)?;
        Err(TrackerError::Busy)
    }
}

impl Resolver for Cache {
    fn lookup(
        &self,
        host: &str,
        addresses: &mut [Ipv4Addr; MAX_DNS_ANSWERS],
    ) -> Result<usize, TrackerError> {
        self.lookup_at(host, addresses, Instant::now())
    }
}

fn publish(answers: &Answers, mut record: Record, started: Instant) {
    let mut guard = answers.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(entries) = guard.as_mut() else {
        return;
    };
    if record.completed.saturating_duration_since(started) >= DEADLINE {
        record.reply = Err(TrackerError::Unavailable);
    }
    if entries.len() == CAPACITY {
        entries.pop_front();
    }
    entries.push_back(record);
}
