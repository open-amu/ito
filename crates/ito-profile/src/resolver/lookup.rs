//! Never retain an owner while inside an uncancellable name service call.
//! Cloning the startup options shares capacity, never answers.

use super::*;
use ito_domain::AddressScope;
use std::{
    net::{SocketAddr, ToSocketAddrs},
    sync::Weak,
    thread,
};

const WORKERS: usize = 2;
type Active = Arc<Mutex<Vec<(Arc<str>, Instant)>>>;

/// A family of ProfileOptions permits two concurrent system calls and
/// queues none. Each worker owns its name and permit until real return,
/// including on unwind. Closing the cache cancels delivery, never joins
/// a stuck system call or lends its capacity to a reopened profile.
#[derive(Clone)]
#[cfg_attr(not(test), derive(Default))]
pub(crate) struct Lookups {
    active: Active,
    #[cfg(test)]
    pub(super) query: Arc<dyn Fn(&str) -> Reply + Send + Sync>,
}

#[cfg(test)]
impl Default for Lookups {
    fn default() -> Self {
        Self {
            active: Arc::default(),
            query: Arc::new(system),
        }
    }
}

/// One slot per absolute name. Only the worker or a failed spawn can
/// return it, even when the cache has already rejected an overdue reply.
pub(super) struct Permit {
    active: Active,
    name: Arc<str>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(name, _)| !Arc::ptr_eq(&self.name, name));
    }
}

impl Lookups {
    pub(super) fn reserve(&self, name: String, now: Instant) -> Result<Permit, TrackerError> {
        let mut active = self.active.lock().map_err(|_| TrackerError::Unavailable)?;
        if let Some((_, started)) = active.iter().find(|(n, _)| **n == name) {
            if now.saturating_duration_since(*started) >= DEADLINE {
                return Err(TrackerError::Unavailable);
            }
            return Err(TrackerError::Busy);
        }
        if active.len() == WORKERS {
            return Err(TrackerError::Busy);
        }
        let name: Arc<str> = Arc::from(name);
        active.push((name.clone(), now));
        Ok(Permit {
            name,
            active: self.active.clone(),
        })
    }

    pub(super) fn start(
        &self,
        permit: Permit,
        answers: Weak<Answers>,
        started: Instant,
    ) -> Result<(), TrackerError> {
        #[cfg(test)]
        let query = self.query.clone();
        #[cfg(not(test))]
        let query = system;
        thread::Builder::new()
            .name("ito-dns".into())
            .spawn(move || {
                if !answers
                    .upgrade()
                    .is_some_and(|cache| cache.lock().is_ok_and(|entries| entries.is_some()))
                {
                    return;
                }
                let reply = query(&permit.name);
                let completed = Instant::now();
                if let Some(cache) = answers.upgrade() {
                    let record = Record {
                        name: permit.name.clone(),
                        completed,
                        reply,
                    };
                    publish(&cache, record, started);
                }
            })
            .map_err(|_| TrackerError::Unavailable)?;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn idle(&self) -> bool {
        self.active.lock().expect("active lookups").is_empty()
    }
}

fn system(absolute: &str) -> Reply {
    let result = (absolute, 0)
        .to_socket_addrs()
        .map_err(|_| TrackerError::Unavailable)?;
    addresses(result)
}

pub(super) fn addresses(result: impl IntoIterator<Item = SocketAddr>) -> Reply {
    let mut answers = Vec::new();
    for address in result {
        let SocketAddr::V4(address) = address else {
            continue;
        };
        if answers.len() == MAX_DNS_ANSWERS {
            return Err(TrackerError::Unavailable);
        }
        if AddressScope::classify((*address.ip()).into()) != AddressScope::Global {
            return Err(TrackerError::Unavailable);
        }
        answers.push(*address.ip());
    }
    if answers.is_empty() {
        return Err(TrackerError::Unavailable);
    }
    Ok(answers)
}
