//! Status visibility and the durable cursor must both remain authorized
//! after waiting. A later acknowledgment cannot change this delivery.

use super::{Batch, ProfileError, Stream, Subscription};
use std::time::{Duration, Instant};

impl Subscription {
    pub(super) fn poll(
        &self,
        stream: &mut Stream,
        timeout: Duration,
    ) -> Result<Option<Batch>, ProfileError> {
        let live = self.shared.playback.has_sessions();
        let wait =
            stream
                .delivery
                .wait(timeout, live, &self.shared.parking.recent(), Instant::now());
        let next = stream.runtime.poll_batch(self.scope, wait);
        self.shared.ensure_open()?;
        let advanced = next?;
        let observations = stream
            .delivery
            .take(&self.shared.parking.recent(), Instant::now());
        let mut statuses = Vec::new();
        let sampled = !observations.is_empty();
        if sampled {
            let keys: Vec<_> = observations.iter().map(|row| row.key).collect();
            let visible = stream.runtime.visible_statuses(self.scope, &keys);
            self.shared.ensure_open()?;
            let visible = visible?;
            let now = Instant::now();
            statuses.extend(
                observations
                    .into_iter()
                    .filter(|row| visible.contains(&row.key))
                    .map(|row| row.at(now)),
            );
        }
        let durable = if advanced {
            let pending = stream.runtime.latest_batch(self.scope);
            self.shared.ensure_open()?;
            pending?.cloned()
        } else {
            None
        };
        if sampled {
            stream.delivery.delivered(Instant::now());
        }
        if !advanced && statuses.is_empty() {
            return Ok(None);
        }
        Ok(Some(Batch { durable, statuses }))
    }
}
