//! A replayed revision may predate the current writer. Interpret its own
//! selection and progress before joining matching observations.

use super::*;

impl TaskView {
    pub(crate) fn parked(&mut self, cause: Parked) {
        self.status.activity = waiting(self.record.desired, cause);
    }

    // Replay can be several revisions behind the current writer. Start
    // with facts from this row alone, including the exact sealed result.
    pub(crate) fn recorded(record: Projection) -> Self {
        let activity = if record.released {
            Activity::Idle
        } else if record.frozen {
            Activity::Blocked(TaskBlocker::Frozen)
        } else if record.recheck_requested {
            Activity::Starting
        } else {
            resting(
                record.desired,
                record.creation,
                record.selection,
                record.completion(),
            )
        };
        let status = TaskStatus {
            activity,
            network: None,
            listening: Listening::Off,
            discovery: Discovery::Off,
            authenticating: false,
            sampled: None,
            pex: false,
            families: None,
            verified: record.progress.map(Into::into),
            traffic: None,
            sharing: SharingView::default(),
        };
        Self {
            title: None,
            record,
            status,
        }
    }
}

pub(super) fn resting(
    desired: Desired,
    creation: CreationStage,
    selection: Option<SelectionStatus>,
    completion: Option<Completion>,
) -> Activity {
    match desired {
        Desired::Removed => Activity::Stopping,
        Desired::Paused => match creation {
            CreationStage::Ready | CreationStage::Rejected => Activity::Idle,
            CreationStage::Dispatching
            | CreationStage::Uncertain
            | CreationStage::Bound
            | CreationStage::Superseded
            | CreationStage::Quarantined => Activity::Stopping,
        },
        Desired::Run if selection.is_none() => Activity::Blocked(TaskBlocker::Selection),
        Desired::Run
            if creation == CreationStage::Ready
                && completion.is_some_and(Completion::wanted_complete) =>
        {
            Activity::Idle
        }
        Desired::Run => Activity::Starting,
    }
}

pub(super) fn waiting(desired: Desired, cause: Parked) -> Activity {
    Activity::Blocked(match cause {
        Parked::Capacity => return Activity::Waiting(WaitReason::Capacity),
        Parked::Retry | Parked::Recheck { .. } => return Activity::Waiting(WaitReason::Retry),
        Parked::Files => TaskBlocker::Files,
        Parked::Damaged => TaskBlocker::Damaged,
        Parked::Space => TaskBlocker::DiskFull,
        Parked::Survey => TaskBlocker::Restore,
        Parked::Frozen => TaskBlocker::Frozen,
        Parked::NoMetainfo => TaskBlocker::MissingMetainfo,
        Parked::NoSelection => TaskBlocker::Selection,
        Parked::ExitRequired => TaskBlocker::ExitProof,
        Parked::Unavailable => TaskBlocker::Backend,
        Parked::Failed(
            ProfileError::Storage(StoreFailure::Busy | StoreFailure::StalePlan)
            | ProfileError::Driver(ito_libtorrent::DriverError::Pending),
        ) => {
            return Activity::Waiting(WaitReason::Retry);
        }
        Parked::Failed(error) => TaskBlocker::after_failure(desired, error),
    })
}
