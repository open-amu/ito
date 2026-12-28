//! One in-flight request per writer and sealed ordinal across all workers.
//! No lock survives a keychain call, store operation or socket wait.

use super::Scheduler;
use crate::{TrackerSlot, WorkerError};
use ito_domain::Binding;
use ito_ports::{
    clock::MonotonicClock,
    network::{NetworkSequence, TrackerError, TrackerEvent},
    store::StoreFailure,
};
use std::{sync::PoisonError, time::Duration};

const MAX_SLOTS: usize = 2048;
const MAX_FAILURES: u8 = 6;

#[derive(Clone, Copy, PartialEq)]
struct Key(Binding, TrackerSlot);

#[derive(Clone, Copy, Default)]
struct State {
    next: Duration,
    failures: u8,
    timeout: Option<NetworkSequence>,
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

pub(crate) struct Attempt<'a> {
    scheduler: &'a Scheduler,
    clock: &'a dyn MonotonicClock,
    key: Key,
    previous: State,
    result: Outcome,
    jitter: u32,
}

enum Outcome {
    Skipped,
    Failed,
    TimedOut(NetworkSequence),
    Sent(TrackerEvent, u32),
}

impl Scheduler {
    pub(crate) fn tracker<'a>(
        &'a self,
        clock: &'a dyn MonotonicClock,
        binding: Binding,
        slot: TrackerSlot,
        stop: bool,
        private: bool,
    ) -> Result<Due<'a>, WorkerError> {
        let key = Key(binding, slot);
        let now = clock.elapsed();
        let mut schedule = self.0.trackers.lock().map_err(|_| StoreFailure::Closed)?;
        let table = &mut schedule.0;
        // Private announcements exclude every other slot on the writer.
        // This reservation spans the reply and its entire peer handoff.
        if private
            && table
                .iter()
                .any(|Entry(Key(owner, _), state)| *owner == binding && state.is_none())
        {
            return Err(StoreFailure::Busy.into());
        }
        let previous = if let Some(entry) = table.iter_mut().find(|x| x.0 == key) {
            let state = entry.1.ok_or(StoreFailure::Busy)?;
            if stop && state.incomplete.is_none() {
                return Err(TrackerError::Invalid.into());
            }
            if (!stop || state.failures != 0) && now < state.next {
                return Ok(Due::Wait(state.next - now));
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
                    .position(|x| {
                        x.1.is_some_and(|s| s.next.saturating_add(Duration::from_secs(3600)) <= now)
                    })
                    .ok_or(TrackerError::Limit)?;
                table.swap_remove(expired);
            }
            table.push(Entry(key, None));
            State::default()
        };
        Ok(Due::Send(Attempt {
            scheduler: self,
            clock,
            key,
            previous,
            result: Outcome::Failed,
            jitter: 0,
        }))
    }
}

impl Attempt<'_> {
    // No tracker operation began. Preserve its previous cadence when a
    // private writer refuses this slot or needs a fresh grant.
    pub(crate) fn skip(&mut self) {
        self.result = Outcome::Skipped;
    }

    // A single timeout cannot distinguish a brief outage from a silent site.
    pub(crate) fn repeat_timeout(&mut self, route: NetworkSequence) -> bool {
        self.result = Outcome::TimedOut(route);
        self.previous.timeout == Some(route)
    }

    pub(crate) fn event(&mut self, left: u64, stop: bool, key: u32) -> TrackerEvent {
        self.jitter = key;
        match self.previous.incomplete {
            _ if stop => TrackerEvent::Stopped,
            None => TrackerEvent::Started,
            Some(true) if left == 0 => TrackerEvent::Completed,
            Some(_) => TrackerEvent::Update,
        }
    }

    pub(crate) fn success(&mut self, event: TrackerEvent, left: u64, interval: u32) -> Duration {
        if event == TrackerEvent::Started {
            self.previous.incomplete = Some(left != 0);
        }
        // Bound slot retention without putting a success on the failure schedule.
        let seconds = interval.clamp(30, 86_400);
        self.result = Outcome::Sent(event, seconds);
        Duration::from_secs(seconds.into())
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        let now = self.clock.elapsed();
        let mut schedule = self
            .scheduler
            .0
            .trackers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let table = &mut schedule.0;
        let Some(index) = table.iter().position(|x| x.0 == self.key) else {
            return;
        };
        let mut state = self.previous;
        let delay = match self.result {
            Outcome::Skipped => {
                if state.next.is_zero() {
                    table.swap_remove(index);
                } else {
                    table[index].1 = Some(state);
                }
                return;
            }
            Outcome::Sent(TrackerEvent::Stopped, _) => {
                table.swap_remove(index);
                return;
            }
            Outcome::Sent(event, seconds) => {
                state.failures = 0;
                state.timeout = None;
                if event == TrackerEvent::Completed {
                    state.incomplete = Some(false);
                }
                seconds
            }
            Outcome::Failed | Outcome::TimedOut(_) => {
                state.timeout = match self.result {
                    Outcome::TimedOut(route) => Some(route),
                    _ => None,
                };
                state.failures = (state.failures + 1).min(MAX_FAILURES);
                let base = if state.failures == MAX_FAILURES {
                    900
                } else {
                    5 << state.failures
                };
                base + self.jitter.rotate_left(state.failures.into()) % (base / 4)
            }
        };
        state.next = now.saturating_add(Duration::from_secs(delay.into()));
        table[index].1 = Some(state);
    }
}
