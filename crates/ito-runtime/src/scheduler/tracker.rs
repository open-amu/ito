//! One in-flight request per writer and authenticated tracker across workers.
//! No lock survives a keychain call, store operation or socket wait.

mod attempt;
mod interval;
#[cfg(test)]
mod tests;

use super::Scheduler;
use crate::{TrackerSlot, WorkerError};
use attempt::Attempt;
use interval::{Cadence, Route};
use ito_domain::{Binding, SourcePrivacy};
use ito_ports::{
    clock::MonotonicClock,
    network::{NetworkAction, TrackerError, TrackerKey, TrackerProtocol},
    store::StoreFailure,
};
use std::time::Duration;

const MAX_SLOTS: usize = 2048;

#[derive(Clone, Copy, PartialEq)]
enum Key {
    Fixed(TrackerSlot),
    Address(TrackerKey),
}

impl Key {
    fn new(slot: TrackerSlot, key: Option<TrackerKey>) -> Self {
        key.map_or(Self::Fixed(slot), Self::Address)
    }
}

/// A read-only observation within the current writer lifetime. No address,
/// authentication tag or information from the reply is retained.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TrackerTiming {
    /// Last result under a verified grant. A wait or local refusal leaves it alone.
    pub last: Option<Result<(), TrackerError>>,
    /// Remaining wait under the last observed route. None for an unscheduled,
    /// due or in-flight slot. Never grants permission to send.
    pub next: Option<Duration>,
}

#[derive(Clone, Copy, Default)]
struct State {
    cadence: Cadence,
    // Remember whether an announced incomplete download still owes completion.
    incomplete: Option<bool>,
}

struct Entry {
    owner: Binding,
    key: Key,
    // None reserves this address through the end of peer handoff.
    state: Option<State>,
    last: Option<Result<(), TrackerError>>,
}

#[derive(Default)]
pub(super) struct Schedule(Vec<Entry>);

pub(crate) enum Due<'a> {
    Wait(Duration),
    Send(Attempt<'a>),
}

impl Scheduler {
    /// Observe without reserving a slot or moving its deadline. Use the same
    /// optional address key and monotonic origin as the announcing client.
    pub fn tracker_timing(
        &self,
        binding: Binding,
        slot: TrackerSlot,
        key: Option<TrackerKey>,
        clock: &dyn MonotonicClock,
    ) -> Result<TrackerTiming, StoreFailure> {
        self.check_open()?;
        let now = clock.elapsed();
        let key = Key::new(slot, key);
        let schedule = self.0.trackers.lock().map_err(|_| StoreFailure::Closed)?;
        let entry = schedule
            .0
            .iter()
            .find(|x| x.owner == binding && x.key == key);
        Ok(
            entry.map_or_else(TrackerTiming::default, |entry| TrackerTiming {
                last: entry.last,
                next: entry.state.and_then(|s| s.cadence.remaining(now)),
            }),
        )
    }

    pub(crate) fn tracker<'a>(
        &'a self,
        clock: &'a dyn MonotonicClock,
        action: &'a NetworkAction,
        slot: TrackerSlot,
        address: Option<TrackerKey>,
        protocol: TrackerProtocol,
        stop: bool,
    ) -> Result<Due<'a>, WorkerError> {
        let binding = action.binding;
        let key = match action.context.privacy {
            SourcePrivacy::Public => Key::new(slot, address),
            SourcePrivacy::Private | SourcePrivacy::DeclaredPublic | SourcePrivacy::Unknown => {
                Key::Fixed(slot)
            }
        };
        let now = clock.elapsed();
        let mut schedule = self.0.trackers.lock().map_err(|_| StoreFailure::Closed)?;
        let table = &mut schedule.0;
        // Private announcements exclude every other slot on the writer.
        // This reservation spans the reply and its entire peer handoff.
        if action.context.privacy == SourcePrivacy::Private
            && table
                .iter()
                .any(|x| x.owner == binding && x.state.is_none())
        {
            return Err(StoreFailure::Busy.into());
        }
        let mut renewal = None;
        let previous = if let Some(entry) = table
            .iter_mut()
            .find(|x| x.owner == binding && x.key == key)
        {
            let state = entry.state.ok_or(StoreFailure::Busy)?;
            if stop && state.incomplete.is_none() {
                return Err(TrackerError::Invalid.into());
            }
            if let Some(delay) = state.cadence.wait(now, stop) {
                let route = Route::new(action, protocol);
                let Some(window) = state.cadence.renewal(now, route, delay) else {
                    return Ok(Due::Wait(delay));
                };
                renewal = Some(window);
            }
            entry.state = None;
            state
        } else {
            if stop {
                return Err(TrackerError::Invalid.into());
            }
            if table.len() == MAX_SLOTS {
                // No site was contacted. As with an in-flight reservation,
                // local contention must leave the tracker's result untouched.
                let expired = table
                    .iter()
                    .position(|x| x.state.is_some_and(|s| s.cadence.expired(now)))
                    .ok_or(StoreFailure::Busy)?;
                table.swap_remove(expired);
            }
            table.push(Entry {
                owner: binding,
                key,
                state: None,
                last: None,
            });
            State::default()
        };
        Ok(Due::Send(Attempt::reserve(
            self, clock, action, key, protocol, renewal, previous,
        )))
    }
}
