//! A locally unavailable endpoint must converge on an observed closed
//! assignment instead of consuming every new preparation sequence.

use std::time::{Duration, Instant};

#[derive(Default)]
pub(in crate::backend::transfer) struct Cooldown(Option<Instant>);

impl Cooldown {
    pub(super) fn start(&mut self, now: Instant) {
        self.0 = Some(now);
    }

    pub(super) fn remaining(&self, now: Instant) -> Option<Duration> {
        let elapsed = now.saturating_duration_since(self.0?);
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
        let tick = Duration::from_nanos(1);
        assert_eq!(cooldown.remaining(now), Some(duration));
        assert_eq!(cooldown.remaining(deadline - tick), Some(tick));
        assert_eq!(cooldown.remaining(deadline), None);
        cooldown.start(deadline);
        assert_eq!(cooldown.remaining(now), Some(duration));
        assert_eq!(cooldown.remaining(deadline), Some(duration));
        assert_eq!(cooldown.remaining(deadline + duration), None);
    }
}
