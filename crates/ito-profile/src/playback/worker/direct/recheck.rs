//! One durable request per control version. Yield to reader work, cancellation
//! and shutdown between pieces, retaining custody through the final commit.

use super::{FileId, Parked, ProfileError, Report, Review, StoreFailure, WatchStore};
use crate::{Task, VerifiedBytes, playback::worker::lease::Owner};
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(in crate::playback::worker) enum Check {
    #[default]
    Waiting,
    Reading {
        task: Box<Task>,
        first: FileId,
        published: Option<Instant>,
    },
    Finished,
}

impl Check {
    pub(in crate::playback::worker) fn finished(&self) -> bool {
        matches!(self, Self::Finished)
    }
}

impl Review<'_> {
    pub(in crate::playback::worker) fn check(
        &self,
        check: &mut Check,
        owner: &mut Owner<'_>,
    ) -> Result<Duration, ProfileError> {
        match self.turn(check, owner) {
            Ok(()) => Ok(Duration::ZERO),
            Err(ProfileError::Storage(StoreFailure::Busy)) => Ok(Duration::from_millis(10)),
            Err(ProfileError::Storage(StoreFailure::QuotaExceeded))
                if let Check::Reading {
                    task, published, ..
                } = check =>
            {
                // Direct proofs compete with existing windows for delivery
                // bytes. Keep the bounded worker, but no refused file pins.
                self.shared
                    .parking
                    .set(task, Report::Waiting(Parked::Capacity));
                *published = None;
                Ok(Duration::from_millis(250))
            }
            Err(error) => Err(error),
        }
    }

    fn turn(&self, check: &mut Check, owner: &mut Owner<'_>) -> Result<(), ProfileError> {
        let shared = self.shared;
        let group = self.group;
        if matches!(check, Check::Waiting) {
            let (task, files) = shared
                .store
                .requested_files(group.scope, group.task)?
                .ok_or(StoreFailure::StalePlan)?;
            if task.control_version() != group.control_version
                || task.direct_playback() != Some(group.selection)
                || !task.recheck_requested()
            {
                return Err(StoreFailure::StalePlan.into());
            }
            let first = *files.first().ok_or(StoreFailure::InvalidPlan)?;
            let wanted = task
                .progress()
                .ok_or(StoreFailure::StalePlan)?
                .wanted_bytes();
            shared
                .parking
                .set(&task, Report::Checking(VerifiedBytes { bytes: 0, wanted }));
            *check = Check::Reading {
                task: Box::new(task),
                first,
                published: None,
            };
        }
        let Check::Reading {
            task,
            first,
            published,
        } = check
        else {
            return Ok(());
        };
        let progress = match owner
            .recheck_direct(task, *first)
            .map_err(ProfileError::from)
        {
            Ok(progress) => progress,
            Err(ProfileError::Storage(
                error @ (StoreFailure::Unavailable
                | StoreFailure::Unauthorized
                | StoreFailure::PieceRecheckRequired { .. }),
            )) => {
                self.failed(*first, error);
                shared.store.wake();
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if published.is_none_or(|last| last.elapsed() >= Duration::from_millis(250))
            || progress.bytes == progress.wanted
        {
            shared.parking.set(task, Report::Checking(progress));
            *published = Some(Instant::now());
        }
        #[cfg(test)]
        {
            let hook = shared
                .playback
                .1
                .after_hash
                .lock()
                .expect("recheck gate")
                .take();
            if let Some(hook) = hook {
                hook();
            }
        }
        if progress.bytes < progress.wanted
            || shared.closing.load(Ordering::Acquire)
            || self.wake.termination().is_some()
        {
            return Ok(());
        }
        shared.verify_lock()?;
        let finished = match owner.finish_recheck(task) {
            Ok(finished) => finished,
            Err(error @ (StoreFailure::Unauthorized | StoreFailure::Unavailable)) => {
                self.failed(*first, error);
                shared.store.wake();
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        shared.parking.set(&finished, Report::Idle);
        shared.store.wake();
        *check = Check::Finished;
        Ok(())
    }
}
