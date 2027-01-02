//! A slow repair or an idle handoff cannot prove that a writer is healthy.
//! Only consecutive, complete picker observations can restore its retries.

use super::{Entry, Parked, Parking, PoisonError, Report, Task};
use ito_domain::ExecutionId;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) enum DamageWindow {
    #[default]
    Clear,
    Once(Option<Healthy>),
    Twice(Option<Healthy>),
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Healthy {
    writer: ExecutionId,
    since: Instant,
    last: Instant,
}

impl DamageWindow {
    pub(super) fn record(&mut self, now: Instant) -> Report {
        let delay = match self {
            Self::Clear => {
                *self = Self::Once(None);
                1
            }
            Self::Once(_) => {
                *self = Self::Twice(None);
                2
            }
            Self::Twice(_) => return Report::Waiting(Parked::Damaged),
        };
        Report::Waiting(Parked::Recheck {
            since: now,
            delay: Duration::from_secs(delay),
        })
    }

    pub(super) fn observe(&mut self, writer: ExecutionId, complete: bool, now: Instant) {
        let samples = match self {
            Self::Clear => return,
            Self::Once(samples) | Self::Twice(samples) => samples,
        };
        if !complete {
            *samples = None;
            return;
        }
        // Sampling normally runs once a second. A pause in observations
        // cannot earn a minute of health while the worker was stalled.
        let since = samples
            .filter(|prior| {
                prior.writer == writer
                    && now.saturating_duration_since(prior.last) <= Duration::from_secs(3)
            })
            .map_or(now, |prior| prior.since);
        if now.saturating_duration_since(since) >= Duration::from_secs(60) {
            *self = Self::Clear;
        } else {
            *samples = Some(Healthy {
                writer,
                since,
                last: now,
            });
        }
    }
}

impl Parking {
    pub(crate) fn damaged(&self, task: &Task, now: Instant) {
        self.update(task, |damage| {
            damage.get_or_insert_with(Box::default).record(now)
        });
    }

    pub(crate) fn sampled(&self, task: &Task, complete: bool, now: Instant) {
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(Entry::Intent {
            control_version,
            damage,
            ..
        }) = entries.get_mut(&task.execution().task.get())
            && *control_version == task.control_version()
            && let Some(window) = damage
        {
            window.observe(task.execution().id, complete, now);
            if **window == DamageWindow::Clear {
                *damage = None;
            }
        }
    }
}
