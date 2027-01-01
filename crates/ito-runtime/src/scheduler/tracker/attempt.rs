//! A reply consumes its interval even if the handoff loses its grant.
//! A private refusal or a skipped renewal preserves the previous schedule.

use super::{
    Key, Scheduler, State,
    interval::{Cadence, Interval, Renewal, Route},
};
use crate::AnnounceProgress;
use ito_ports::{
    clock::MonotonicClock,
    network::{
        NetworkAction, NetworkConnections, NetworkSequence, TrackerError, TrackerEvent,
        TrackerProtocol, TrackerReply,
    },
};
use std::{sync::PoisonError, time::Duration};

pub(crate) struct Attempt<'a> {
    scheduler: &'a Scheduler,
    clock: &'a dyn MonotonicClock,
    action: &'a NetworkAction,
    key: Key,
    protocol: TrackerProtocol,
    renewal: Option<Renewal>,
    previous: State,
    result: Outcome,
    observation: Option<Result<(), TrackerError>>,
    jitter: u32,
}

enum Outcome {
    Skipped,
    Failed,
    TimedOut(NetworkSequence),
    Sent(TrackerEvent, Interval),
}

impl<'a> Attempt<'a> {
    pub(super) fn reserve(
        scheduler: &'a Scheduler,
        clock: &'a dyn MonotonicClock,
        action: &'a NetworkAction,
        key: Key,
        protocol: TrackerProtocol,
        renewal: Option<Renewal>,
        previous: State,
    ) -> Self {
        Self {
            scheduler,
            clock,
            action,
            key,
            protocol,
            renewal,
            previous,
            // A failed local inspection cannot shorten a station minimum.
            result: if renewal.is_some() {
                Outcome::Skipped
            } else {
                Outcome::Failed
            },
            jitter: 0,
            observation: None,
        }
    }

    pub(crate) fn deferred(&mut self, connections: NetworkConnections) -> Option<AnnounceProgress> {
        let wait = self.renewal?.deferred(connections);
        self.previous.cadence.observe(connections);
        wait
    }

    // Keep reporting separate from the wire interval. A late reply
    // consumes time even if a withdrawal suppresses its result.
    pub(crate) fn record(&mut self, result: Result<(), TrackerError>) {
        if result.is_ok() || result.is_err_and(ito_engine::network::tracker_failed) {
            self.observation = Some(result);
        }
    }

    // No tracker operation began. Preserve its previous cadence when a
    // private writer refuses this slot or needs a fresh grant.
    pub(crate) fn skip(&mut self) {
        self.result = Outcome::Skipped;
    }

    // A single timeout cannot distinguish a brief outage from a silent site.
    pub(crate) fn repeat_timeout(&mut self, route: NetworkSequence) -> bool {
        self.result = Outcome::TimedOut(route);
        self.previous.cadence.timed_out(route)
    }

    pub(crate) fn start(&mut self, key: u32) {
        self.result = Outcome::Failed;
        self.jitter = key;
    }

    pub(crate) fn event(&self, left: u64, stop: bool) -> TrackerEvent {
        match self.previous.incomplete {
            _ if stop => TrackerEvent::Stopped,
            None => TrackerEvent::Started,
            Some(true) if left == 0 => TrackerEvent::Completed,
            Some(_) => TrackerEvent::Update,
        }
    }

    pub(crate) fn success(
        &mut self,
        event: TrackerEvent,
        left: u64,
        reply: &TrackerReply,
    ) -> Duration {
        if event == TrackerEvent::Started {
            self.previous.incomplete = Some(left != 0);
        }
        let interval = Interval::new(reply);
        self.result = Outcome::Sent(event, interval);
        interval.regular()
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
        let Some(index) = table
            .iter()
            .position(|x| x.owner == self.action.binding && x.key == self.key)
        else {
            return;
        };
        let mut state = self.previous;
        state.cadence = match self.result {
            Outcome::Skipped => {
                if matches!(state.cadence, Cadence::Fresh) {
                    table.swap_remove(index);
                } else {
                    table[index].state = Some(state);
                }
                return;
            }
            Outcome::Sent(TrackerEvent::Stopped, _) => {
                table.swap_remove(index);
                return;
            }
            Outcome::Sent(event, interval) => {
                if event == TrackerEvent::Completed {
                    state.incomplete = Some(false);
                }
                interval.after_reply(now, Route::new(self.action, self.protocol))
            }
            Outcome::Failed => state.cadence.backoff(now, self.jitter, None),
            Outcome::TimedOut(route) => state.cadence.backoff(now, self.jitter, Some(route)),
        };
        table[index].state = Some(state);
        if let Some(observation) = self.observation {
            table[index].last = Some(observation);
        }
    }
}
