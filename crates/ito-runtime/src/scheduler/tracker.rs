//! One in-flight request per writer and sealed ordinal across all workers.
//! No lock survives a keychain call, store operation or socket wait.

mod attempt;
mod interval;

use super::Scheduler;
use crate::{TrackerSlot, WorkerError};
use attempt::Attempt;
use interval::{Cadence, Route};
use ito_domain::{Binding, SourcePrivacy};
use ito_ports::{
    clock::MonotonicClock,
    network::{NetworkAction, TrackerError, TrackerProtocol},
    store::StoreFailure,
};
use std::time::Duration;

const MAX_SLOTS: usize = 2048;

#[derive(Clone, Copy, PartialEq)]
struct Key(Binding, TrackerSlot);

#[derive(Clone, Copy, Default)]
struct State {
    cadence: Cadence,
    // Remember whether an announced incomplete download still owes completion.
    incomplete: Option<bool>,
}

struct Entry(Key, Option<State>);

#[derive(Default)]
pub(super) struct Schedule(Vec<Entry>);

pub(crate) enum Due<'a> {
    Wait(Duration),
    Send(Attempt<'a>),
}

impl Scheduler {
    pub(crate) fn tracker<'a>(
        &'a self,
        clock: &'a dyn MonotonicClock,
        action: &'a NetworkAction,
        slot: TrackerSlot,
        protocol: TrackerProtocol,
        stop: bool,
    ) -> Result<Due<'a>, WorkerError> {
        let binding = action.binding;
        let key = Key(binding, slot);
        let now = clock.elapsed();
        let mut schedule = self.0.trackers.lock().map_err(|_| StoreFailure::Closed)?;
        let table = &mut schedule.0;
        // Private announcements exclude every other slot on the writer.
        // This reservation spans the reply and its entire peer handoff.
        if action.context.privacy == SourcePrivacy::Private
            && table
                .iter()
                .any(|Entry(Key(owner, _), state)| *owner == binding && state.is_none())
        {
            return Err(StoreFailure::Busy.into());
        }
        let mut renewal = None;
        let previous = if let Some(entry) = table.iter_mut().find(|x| x.0 == key) {
            let state = entry.1.ok_or(StoreFailure::Busy)?;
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
            entry.1 = None;
            state
        } else {
            if stop {
                return Err(TrackerError::Invalid.into());
            }
            if table.len() == MAX_SLOTS {
                let expired = table
                    .iter()
                    .position(|x| x.1.is_some_and(|s| s.cadence.expired(now)))
                    .ok_or(TrackerError::Limit)?;
                table.swap_remove(expired);
            }
            table.push(Entry(key, None));
            State::default()
        };
        Ok(Due::Send(Attempt::reserve(
            self, clock, action, slot, protocol, renewal, previous,
        )))
    }
}
