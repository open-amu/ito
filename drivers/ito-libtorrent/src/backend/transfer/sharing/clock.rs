//! Native authorization can disappear asynchronously but cannot reappear
//! without the descriptor owner. Every owner transition fences this interval.

use super::{DriverError, Instant, Result, StoreFailure};
use std::time::Duration;

#[derive(Default)]
pub(super) struct ActiveTime {
    eligible_since: Option<Instant>,
    credited: Duration,
}

impl ActiveTime {
    pub(super) fn interrupt(&mut self) {
        self.eligible_since = None;
    }

    pub(super) fn record(&mut self, now: Instant, eligible: bool) -> Result<()> {
        if !eligible {
            self.interrupt();
            return Ok(());
        }
        if let Some(start) = self.eligible_since.replace(now)
            && let Some(interval) = now.checked_duration_since(start)
        {
            self.credited = self
                .credited
                .checked_add(interval)
                .ok_or(DriverError::Storage(StoreFailure::OutOfRange))?;
        }
        Ok(())
    }

    pub(super) fn milliseconds(&self) -> std::result::Result<u64, StoreFailure> {
        u64::try_from(self.credited.as_millis()).map_err(|_| StoreFailure::OutOfRange)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eligibility_gaps_and_revocation_cannot_be_credited_after_a_new_grant() {
        let origin = Instant::now();
        let at = |micros| origin + Duration::from_micros(micros);
        let mut clock = ActiveTime::default();
        for (micros, eligible) in [
            (0, false),
            (10, true),
            (610, true),
            (610, true),
            (1100, false),
            (1200, true),
            (1600, true),
        ] {
            clock.record(at(micros), eligible).expect("tick");
        }
        assert_eq!(clock.milliseconds(), Ok(1));
        clock.interrupt();
        clock.record(at(500000), true).expect("new permission");
        clock.record(at(504000), true).expect("verified sharing");
        assert_eq!(clock.milliseconds(), Ok(5));
    }
}
