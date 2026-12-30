//! Status visibility and the durable cursor must both remain authorized
//! after waiting. A later acknowledgment cannot change this delivery.

use super::{Batch, ProfileError, Stream, Subscription};
use std::time::{Duration, Instant};

impl Subscription {
    pub(super) fn advance(
        &self,
        stream: &mut Stream,
        timeout: Duration,
    ) -> Result<Instant, ProfileError> {
        let live = self.shared.playback.has_sessions();
        let limit = if live {
            super::delivery::INTERVAL
        } else {
            Duration::from_secs(1)
        };
        let deadline = Instant::now() + timeout.min(limit);
        if !stream.awaiting_delivery {
            stream.awaiting_delivery = self.shared.call_until(deadline, || {
                let now = Instant::now();
                let wait = stream.delivery.wait(
                    deadline.saturating_duration_since(now),
                    live,
                    &self.shared.parking.recent(),
                    now,
                );
                Ok(stream.runtime.poll_batch(self.scope, wait)?)
            })?;
        }
        Ok(deadline)
    }

    pub(super) fn poll(
        &self,
        stream: &mut Stream,
        timeout: Duration,
    ) -> Result<Option<Batch>, ProfileError> {
        let deadline = self.advance(stream, timeout)?;
        let observations = stream
            .delivery
            .take(&self.shared.parking.recent(), Instant::now());
        let mut statuses = Vec::new();
        let sampled = !observations.is_empty();
        if sampled {
            let keys: Vec<_> = observations.iter().map(|row| row.key).collect();
            let visible = self.shared.call_until(deadline, || {
                Ok(stream.runtime.visible_statuses(self.scope, &keys)?)
            })?;
            let now = Instant::now();
            statuses.extend(
                observations
                    .into_iter()
                    .filter(|row| visible.contains(&row.key))
                    .map(|row| row.at(now)),
            );
        }
        let durable = if stream.awaiting_delivery {
            self.shared.call_until(deadline, || {
                Ok(stream.runtime.latest_batch(self.scope)?.cloned())
            })?
        } else {
            None
        };
        self.shared.ensure_open()?;
        stream.awaiting_delivery = false;
        if sampled {
            stream.delivery.delivered(Instant::now());
        }
        if durable.is_none() && statuses.is_empty() {
            return Ok(None);
        }
        Ok(Some(Batch { durable, statuses }))
    }
}
