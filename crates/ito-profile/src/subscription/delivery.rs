//! Each subscriber keeps its own pace. No timer runs between calls, and
//! an idle profile retains the normal durable poll timeout.

use super::{ProfileError, Runtime, Subscription};
use crate::{
    Projection, StoreFailure,
    status::{Latest, Recent},
};
use ito_ports::watch::{StatusKey, VisibleStatus};
use std::time::{Duration, Instant};

pub(super) const INTERVAL: Duration = Duration::from_millis(250);

#[derive(Clone, Default)]
pub(super) struct Delivery {
    after: u64,
    // Remember only keys ahead of replay. An evicted value disappears
    // even if this stream has not caught up with the durable log.
    deferred: Vec<StatusKey>,
    last: Option<Instant>,
}

impl Delivery {
    pub(super) fn restart(&mut self) {
        self.after = 0;
        self.deferred.clear();
    }

    fn remaining(&self, now: Instant) -> Duration {
        self.last.map_or(Duration::ZERO, |last| {
            INTERVAL.saturating_sub(now.saturating_duration_since(last))
        })
    }

    pub(super) fn wait(
        &self,
        timeout: Duration,
        live: bool,
        recent: &Recent,
        now: Instant,
    ) -> Duration {
        if !self.deferred.is_empty() || recent.changed(self.after) {
            timeout.min(self.remaining(now))
        } else if live {
            timeout.min(INTERVAL)
        } else {
            timeout
        }
    }

    pub(super) fn take(&mut self, recent: &Recent, now: Instant) -> Vec<Latest> {
        if self.remaining(now).is_zero() {
            recent.pending(&mut self.after, &std::mem::take(&mut self.deferred))
        } else {
            Vec::new()
        }
    }

    pub(super) fn defer(&mut self, key: StatusKey) {
        self.deferred.push(key);
    }

    pub(super) fn delivered(&mut self, now: Instant) {
        self.last = Some(now);
    }
}

impl Subscription {
    pub(super) fn observations(
        &self,
        runtime: &mut Runtime,
        delivery: &mut Delivery,
        through: u64,
    ) -> Result<Vec<(Projection, Latest)>, ProfileError> {
        let observations = delivery.take(&self.shared.parking.recent(), Instant::now());
        let mut samples = Vec::new();
        if !observations.is_empty() {
            let keys: Vec<_> = observations.iter().map(|row| row.key).collect();
            let visible = runtime.visible_statuses(self.scope, &keys)?;
            for VisibleStatus { key, record } in visible {
                if record.sequence.get() > through {
                    delivery.defer(key);
                    continue;
                }
                let sample = observations
                    .iter()
                    .find(|row| row.key == key)
                    .ok_or(StoreFailure::Corrupt)?;
                samples.push((record, *sample));
            }
        }
        self.shared.ensure_open()?;
        Ok(samples)
    }
}

#[cfg(test)]
mod tests;
