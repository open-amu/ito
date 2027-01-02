//! Publish a physical blocker only for a still-authorized file. A committed
//! damage report applies to all readers of the same sealed execution.

mod recheck;
pub(super) use recheck::Check;

use super::{Group, PlaybackWake, ProfileError, Shared, StoreFailure};
use crate::{
    coordinator::{Parked, Report},
    reading::reread,
};
use ito_domain::{Desired, FileId};
use ito_ports::{playback::PlaybackStore, watch::WatchStore};

pub(super) struct Review<'a> {
    shared: &'a Shared,
    group: Group,
    wake: &'a PlaybackWake,
}

impl<'a> Review<'a> {
    pub(super) fn new(shared: &'a Shared, group: Group, wake: &'a PlaybackWake) -> Self {
        Self {
            shared,
            group,
            wake,
        }
    }

    pub(super) fn opened(&self, file: FileId, error: Option<&ProfileError>) {
        let group = self.group;
        if let Some(ProfileError::Storage(StoreFailure::Unauthorized | StoreFailure::Unavailable)) =
            error
            && self
                .shared
                .store
                .playback_grant(group.scope, group.task, group.selection, file)
                .is_ok()
        {
            self.files(Report::Waiting(Parked::Files));
        } else if error.is_none() {
            self.files(Report::Idle);
        }
    }

    fn files(&self, report: Report) {
        if let Ok(task) = self.shared.task(self.group.task)
            && task.control_version() == self.group.control_version
            && task.inherited_coverage() == Some(self.group.selection)
            && (report != Report::Idle || !task.recheck_requested())
        {
            self.shared.parking.set(&task, report);
        }
    }

    pub(super) fn failed(&self, file: FileId, error: StoreFailure) {
        match error {
            StoreFailure::PieceRecheckRequired { .. } => {
                let shared = self.shared;
                if let Ok(task) = reread(shared, || shared.task(self.group.task))
                    && task.control_version() == self.group.control_version
                    && task.completion().is_none()
                {
                    shared.parking.damaged(&task, std::time::Instant::now());
                    if task.desired() == Desired::Run
                        && !shared.parking.get(&task).refuses_reader(&task)
                    {
                        self.wake.finish(StoreFailure::Busy);
                        shared.store.wake();
                        return;
                    }
                }
                self.wake.finish(error);
            }
            StoreFailure::Unavailable | StoreFailure::Unauthorized => {
                self.opened(file, Some(&error.into()));
                self.wake.finish(if error == StoreFailure::Unavailable {
                    StoreFailure::Busy
                } else {
                    error
                });
            }
            _ => {}
        }
    }
}
