//! Slot admission and reader demand share the same interpretation of a
//! parked task. A retained byte count grants neither a slot nor a lease.

use super::{Hold, Instant, Local, Observation, ProfileError, RouteFact, Task};
use std::{sync::Arc, time::Duration};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Parked {
    Capacity,
    Retry,
    Files,
    Recheck { since: Instant, delay: Duration },
    Damaged,
    Space,
    Survey,
    Frozen,
    NoMetainfo,
    NoSelection,
    ExitRequired,
    Unavailable,
    Failed(ProfileError),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum Report {
    #[default]
    Idle,
    Checking(crate::VerifiedBytes),
    Retained(Observation),
    Live(Hold, RouteFact, Observation),
    Waiting(Parked),
    LostWorker,
}

impl Report {
    // A new seal supersedes both the aggregate and its individual files.
    // No live bitmap escapes the worker that took the sample.
    pub(crate) fn sample(&self, task: &Task) -> Option<&ito_runtime::PickerSample> {
        match self {
            Self::Live(_, _, observation) | Self::Retained(observation) => observation.sample(task),
            Self::Idle | Self::Checking(_) | Self::Waiting(_) | Self::LostWorker => None,
        }
    }

    pub(crate) fn file_progress(&self, task: &Task) -> Option<Arc<[ito_domain::FileProgress]>> {
        Some(Arc::clone(&self.sample(task)?.files))
    }

    pub(in crate::coordinator) fn files(&self) -> bool {
        matches!(
            self,
            Self::Live(Hold::Normal(Local::Files), ..) | Self::Waiting(Parked::Files)
        )
    }

    pub(in crate::coordinator) fn refused(&self, task: &Task, now: Instant) -> bool {
        if let Self::Waiting(Parked::Recheck { since, delay }) = self {
            return now.saturating_duration_since(*since) < *delay;
        }
        self.stopped(task)
    }

    // Delayed retries still serve the reader. Missing metainfo needs the
    // host, but admission must keep checking for a newly supplied copy.
    pub(crate) fn refuses_reader(&self, task: &Task) -> bool {
        self.stopped(task)
            || matches!(
                self,
                Self::LostWorker
                    | Self::Waiting(
                        Parked::NoMetainfo
                            | Parked::ExitRequired
                            | Parked::Failed(ProfileError::Missing)
                    )
            )
    }

    fn stopped(&self, task: &Task) -> bool {
        matches!(
            self,
            Self::Live(Hold::Normal(Local::Metainfo), ..) | Self::Waiting(Parked::Damaged)
        ) || (self.files() && task.selection().is_none())
    }
}
