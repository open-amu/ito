//! The regular interval applies to the original grant. A replacement
//! with no connections can request fresh candidates after a bounded wait.

use crate::AnnounceProgress;
use ito_domain::SourcePrivacy;
use ito_ports::{
    network::{NetworkAction, NetworkConnections, NetworkSequence, TrackerProtocol, TrackerReply},
    store::History,
};
use std::time::Duration;

const MAX_FAILURES: u8 = 6;
const MAX_REGULAR: u32 = 86_400;

#[derive(Clone, Copy)]
pub(super) struct Route {
    history: History,
    sequence: NetworkSequence,
    protocol: TrackerProtocol,
    privacy: SourcePrivacy,
}

impl Route {
    pub(super) fn new(action: &NetworkAction, protocol: TrackerProtocol) -> Self {
        Self {
            history: action.history,
            sequence: action.sequence,
            protocol,
            privacy: action.context.privacy,
        }
    }

    fn replaces(self, prior: Self) -> bool {
        self.history == prior.history
            && self.protocol == prior.protocol
            && self.privacy == prior.privacy
            && self.sequence > prior.sequence
    }
}

#[derive(Clone, Copy)]
pub(super) struct Interval {
    regular: u32,
    minimum: u32,
}

impl Interval {
    pub(super) fn new(reply: &TrackerReply) -> Self {
        // Bound ordinary updates. Never shorten an explicit minimum,
        // even when a station requests more than one day.
        let minimum = reply.min_interval.max(5);
        let regular = reply.interval.clamp(30, MAX_REGULAR).max(minimum);
        Self { regular, minimum }
    }

    pub(super) fn regular(self) -> Duration {
        Duration::from_secs(self.regular.into())
    }

    pub(super) fn after_reply(self, now: Duration, route: Route) -> Cadence {
        Cadence::Sent {
            issued: now,
            interval: self,
            route,
            disconnected: false,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) enum Cadence {
    #[default]
    Fresh,
    Sent {
        issued: Duration,
        interval: Interval,
        route: Route,
        disconnected: bool,
    },
    Backoff {
        issued: Duration,
        delay: Duration,
        failures: u8,
        timeout: Option<NetworkSequence>,
    },
}

impl Cadence {
    // A verified replacement route with no peers waits for the station
    // minimum. Observations share the original monotonic baseline.
    pub(super) fn observe(&mut self, connections: NetworkConnections) {
        if let Self::Sent { disconnected, .. } = self {
            *disconnected = connections == NetworkConnections::default();
        }
    }

    pub(super) fn remaining(self, now: Duration) -> Option<Duration> {
        if let Self::Sent {
            issued,
            interval,
            disconnected: true,
            ..
        } = self
        {
            let remaining = Duration::from_secs(interval.minimum.into())
                .saturating_sub(now.saturating_sub(issued));
            return (!remaining.is_zero()).then_some(remaining);
        }
        self.wait(now, false)
    }

    // Measure elapsed time so even a maximum minimum cannot overflow
    // the monotonic clock or turn a later inspection into an early send.
    fn period(self) -> (Duration, Duration) {
        match self {
            Self::Fresh => (Duration::ZERO, Duration::ZERO),
            Self::Sent {
                issued, interval, ..
            } => (issued, interval.regular()),
            Self::Backoff { issued, delay, .. } => (issued, delay),
        }
    }

    pub(super) fn expired(self, now: Duration) -> bool {
        let (issued, period) = self.period();
        now.saturating_sub(issued).saturating_sub(period) >= Duration::from_secs(3600)
    }

    pub(super) fn wait(self, now: Duration, stop: bool) -> Option<Duration> {
        if stop && matches!(self, Self::Sent { .. }) {
            return None;
        }
        let (issued, period) = self.period();
        let remaining = period.saturating_sub(now.saturating_sub(issued));
        (!remaining.is_zero()).then_some(remaining)
    }

    pub(super) fn renewal(self, now: Duration, route: Route, regular: Duration) -> Option<Renewal> {
        match self {
            Self::Sent {
                issued,
                interval,
                route: prior,
                ..
            } if route.replaces(prior) => Some(Renewal {
                regular,
                minimum: Duration::from_secs(interval.minimum.into())
                    .saturating_sub(now.saturating_sub(issued)),
            }),
            _ => None,
        }
    }

    pub(super) fn timed_out(self, route: NetworkSequence) -> bool {
        matches!(self, Self::Backoff { timeout: Some(prior), .. } if prior == route)
    }

    pub(super) fn backoff(
        self,
        now: Duration,
        jitter: u32,
        timeout: Option<NetworkSequence>,
    ) -> Self {
        let failures = match self {
            Self::Fresh | Self::Sent { .. } => 1,
            Self::Backoff { failures, .. } => (failures + 1).min(MAX_FAILURES),
        };
        let base = if failures == MAX_FAILURES {
            900
        } else {
            5 << failures
        };
        let delay = base + jitter.rotate_left(failures.into()) % (base / 4);
        Self::Backoff {
            issued: now,
            delay: Duration::from_secs(delay.into()),
            failures,
            timeout,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Renewal {
    regular: Duration,
    minimum: Duration,
}

impl Renewal {
    pub(super) fn deferred(self, connections: NetworkConnections) -> Option<AnnounceProgress> {
        if connections != NetworkConnections::default() {
            return Some(AnnounceProgress::Deferred(self.regular));
        }
        (!self.minimum.is_zero()).then_some(AnnounceProgress::WaitingForInterval(self.minimum))
    }
}
