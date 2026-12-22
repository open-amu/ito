//! A locally unavailable endpoint must converge on an observed closed
//! assignment instead of consuming every new preparation sequence.

use std::time::{Duration, Instant};

#[derive(Default)]
pub(in crate::backend::transfer) struct Cooldown(Option<Instant>);

impl Cooldown {
    pub(super) fn start(&mut self, now: Instant) {
        self.0 = Some(now);
    }

    pub(super) fn available(&self, now: Instant) -> bool {
        self.0
            .is_none_or(|failed| now.saturating_duration_since(failed) >= Duration::from_secs(30))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_failure_restarts_the_interval_and_only_expiry_allows_another_grant() {
        let now = Instant::now();
        let mut cooldown = Cooldown::default();
        assert!(cooldown.available(now));
        cooldown.start(now);
        let deadline = now + Duration::from_secs(30);
        assert!(!cooldown.available(deadline - Duration::from_nanos(1)));
        assert!(cooldown.available(deadline));
        cooldown.start(deadline);
        assert!(!cooldown.available(now));
        assert!(!cooldown.available(deadline));
        assert!(cooldown.available(deadline + Duration::from_secs(30)));
    }
}
