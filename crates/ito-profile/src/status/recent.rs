//! Keep at most one observation per task and 64 per profile. Publishing
//! never touches the store or wakes sessions. Readers have independent clocks.

use super::{Activity, Discovery, TaskBlocker, TaskStatus, reason};
use crate::{Task, TaskId, coordinator::Report};
use ito_ports::watch::{STATUS_ROWS, StatusKey};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// A disposable observation for a specific task and intent. Ignore an
/// obsolete control version. Refresh a missed value with task_view.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct StatusUpdate {
    /// Task in the subscription's profile.
    pub task: TaskId,
    /// The accepted user intent for this observation.
    pub control_version: ito_domain::ControlVersion,
    /// Latest activity, discovery and progress, without a replay position.
    pub status: TaskStatus,
}

#[derive(Clone, Copy)]
pub(crate) struct Latest {
    pub(crate) key: StatusKey,
    status: TaskStatus,
    published: Instant,
    traffic_sampled: Option<Instant>,
    sequence: u64,
}

impl Latest {
    pub(crate) fn at(self, now: Instant) -> StatusUpdate {
        let mut status = with_current_traffic(self.status, self.traffic_sampled, now);
        if let Discovery::Waiting(delay) = status.discovery {
            let remaining = delay.saturating_sub(now.saturating_duration_since(self.published));
            status.discovery = if remaining == Duration::ZERO {
                Discovery::Active
            } else {
                Discovery::Waiting(remaining)
            };
        }
        StatusUpdate {
            task: self.key.task,
            control_version: self.key.control_version,
            status,
        }
    }
}

// Expire rates and peers after three missed one-second measurements.
// A writer blocked on files or space loses its live rates immediately.
// Progress and cumulative counters remain valid in both cases.
pub(super) fn with_current_traffic(
    mut status: TaskStatus,
    sampled: Option<Instant>,
    now: Instant,
) -> TaskStatus {
    let blocked = matches!(
        status.activity,
        Activity::Blocked(TaskBlocker::Files | TaskBlocker::DiskFull)
    );
    let expired =
        sampled.is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(3));
    if let Some(traffic) = &mut status.traffic
        && (blocked || expired)
    {
        traffic.download_bytes_per_second = 0;
        traffic.upload_bytes_per_second = 0;
        traffic.peers = None;
    }
    status
}

/// One profile owns the newest 64 reports. Replacement or release
/// discards the old entry. Dropping the profile frees the entire buffer.
#[derive(Default)]
pub(crate) struct Recent {
    entries: VecDeque<Latest>,
    sequence: u64,
}

impl Recent {
    pub(crate) fn publish(&mut self, task: &Task, report: Report, now: Instant) {
        let key = StatusKey {
            task: task.execution().task,
            execution: task.execution().id,
            control_version: task.control_version(),
        };
        self.forget(key.task);
        // On counter exhaustion reject the disposable update. A stale
        // value must never appear new again, even to a very slow reader.
        let Some(sequence) = self.sequence.checked_add(1) else {
            return;
        };
        if self.entries.len() == STATUS_ROWS {
            self.entries.pop_front();
        }
        self.sequence = sequence;
        // Route updates change the countdown, not the age of an earlier
        // measurement by the same writer.
        let (status, traffic_sampled) = reason::project(task, report, now);
        self.entries.push_back(Latest {
            key,
            status,
            published: now,
            traffic_sampled,
            sequence,
        });
    }

    pub(crate) fn forget(&mut self, task: TaskId) {
        self.entries.retain(|entry| entry.key.task != task);
    }

    pub(crate) fn changed(&self, after: u64) -> bool {
        !self.entries.is_empty() && after != self.sequence
    }

    pub(crate) fn since(&self, after: &mut u64) -> Vec<Latest> {
        let rows = self
            .entries
            .iter()
            .filter(|entry| entry.sequence > *after)
            .copied()
            .collect();
        *after = self.sequence;
        rows
    }
}
