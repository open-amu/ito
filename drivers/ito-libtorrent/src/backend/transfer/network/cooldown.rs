//! A locally unavailable endpoint must converge on an observed closed
//! assignment instead of consuming every new preparation sequence.

use ito_ports::network::NetworkHold;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(in crate::backend::transfer) struct Cooldown {
    since: Option<Instant>,
    listener_only: bool,
}

impl Cooldown {
    pub(super) fn start(&mut self, now: Instant) {
        self.since = Some(now);
        self.listener_only = false;
    }

    pub(super) fn listener_failed(&mut self, now: Instant) {
        self.since = Some(now);
        self.listener_only = true;
    }

    pub(super) fn hold(&self, now: Instant, registered: bool) -> Option<NetworkHold> {
        let delay = self.remaining(now)?;
        if self.listener_only {
            return registered.then_some(NetworkHold::ListenerUnavailable(delay));
        }
        Some(NetworkHold::Cooldown(delay))
    }

    pub(super) fn remaining(&self, now: Instant) -> Option<Duration> {
        let elapsed = now.saturating_duration_since(self.since?);
        let delay = Duration::from_secs(30).saturating_sub(elapsed);
        (!delay.is_zero()).then_some(delay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_failure_restarts_the_interval_and_only_expiry_allows_another_grant() {
        let now = Instant::now();
        let mut cooldown = Cooldown::default();
        assert_eq!(cooldown.remaining(now), None);
        cooldown.start(now);
        let duration = Duration::from_secs(30);
        let deadline = now + duration;
        assert_eq!(
            cooldown.hold(now, false),
            Some(NetworkHold::Cooldown(duration))
        );
        let tick = Duration::from_nanos(1);
        assert_eq!(cooldown.remaining(now), Some(duration));
        assert_eq!(cooldown.remaining(deadline - tick), Some(tick));
        assert_eq!(cooldown.remaining(deadline), None);
        cooldown.listener_failed(now);
        assert_eq!(
            cooldown.hold(now, true),
            Some(NetworkHold::ListenerUnavailable(duration))
        );
        assert_eq!(cooldown.hold(now, false), None);
        assert_eq!(cooldown.hold(deadline, true), None);
        cooldown.start(deadline);
        assert_eq!(
            cooldown.hold(deadline, false),
            Some(NetworkHold::Cooldown(duration))
        );
        assert_eq!(cooldown.remaining(now), Some(duration));
        assert_eq!(cooldown.remaining(deadline), Some(duration));
        assert_eq!(cooldown.remaining(deadline + duration), None);
    }
}
