//! A proposal may wait on a key provider. Only its final authorization,
//! acceptance and local withdrawal exclude other edits and new sends.

use super::{ProfileClient, TaskEdit};
use crate::{
    ControlVersion, PlanError, ProfileError, ServiceError, StoreFailure, Task, TaskId,
    client::{intent::check_version, request::Submission, sharing::managed},
};
use ito_ports::{
    acceptance::{Admission, Command, ConfigureTask, EngineService, TaskSetting},
    sharing::SharingIntent,
    sources::{SealedSources, SourceStore, TrackerBatch},
};
use std::sync::Arc;

#[cfg_attr(feature = "bindings", uniffi::export)]
impl ProfileClient {
    /// Commit one setting before applying it to a running task. A matching
    /// value keeps its version. Replacing or removing a public tracker
    /// requires the version observed with its slot. A pending explicit
    /// recheck defers changes. Retry a busy call with the original input.
    pub fn configure_task(
        &self,
        task: TaskId,
        edit: TaskEdit,
        expected: Option<ControlVersion>,
    ) -> Result<ControlVersion, ProfileError> {
        let mut submission = Submission::default();
        let mut inserted = None;
        let checked = || {
            let current = self.task(task)?;
            let version = check_version(&current, expected)?;
            current
                .check_command(task, version)
                .map_err(PlanError::from)
                .map_err(ServiceError::from)?;
            Ok::<_, ProfileError>(current)
        };
        self.shared.call(|| {
            let guard = self.shared.exclusive(task)?;
            let current = checked()?;
            let _workspace;
            let (_edit, current, batch) = if let Some(change) = edit.tracker(expected)? {
                drop(guard);
                _workspace = self.shared.scheduler.admit_metainfo()?;
                let proposal = self.prepare_trackers(&current, change, &mut inserted)?;
                let guard = self.shared.exclusive(task)?;
                let latest = checked()?;
                if latest.execution() != current.execution()
                    || latest.control_version() != current.control_version()
                    || latest.download() != current.download()
                    || latest.is_released() != current.is_released()
                    || latest.is_frozen() != current.is_frozen()
                {
                    return Err(StoreFailure::Busy.into());
                }
                self.shared.announcers.idle(task)?;
                (guard, latest, proposal.map(Arc::new))
            } else {
                (guard, current, None)
            };
            let setting = match &edit {
                TaskEdit::Queue(movement) => TaskSetting::Queue(*movement),
                TaskEdit::Limits(limits) => TaskSetting::Limits(*limits),
                TaskEdit::Prefer(files) => self.preferred(&current, files)?,
                TaskEdit::Sharing(policy) => TaskSetting::Sharing(managed(policy)?),
                TaskEdit::AddTracker { .. }
                | TaskEdit::ReplaceTracker { .. }
                | TaskEdit::RemoveTracker { .. } => {
                    TaskSetting::Trackers(TrackerBatch::of(batch.as_deref()))
                }
            };
            self.submit_setting(&current, setting, batch, &mut submission)
        })
    }
}

impl ProfileClient {
    fn submit_setting(
        &self,
        current: &Task,
        setting: TaskSetting,
        batch: Option<Arc<SealedSources>>,
        submission: &mut Submission,
    ) -> Result<ControlVersion, ProfileError> {
        let task = current.execution().task;
        let expected = current.control_version();
        let store = &self.shared.store;
        let withdraw = if let TaskSetting::Sharing(policy) = setting {
            let original = store.sharing_policy(self.scope, task, expected)?;
            if original == policy {
                return Ok(expected);
            }
            original != SharingIntent::default()
        } else {
            match store.setting_changes(self.scope, current, setting.clone()) {
                Ok(false) => return Ok(expected),
                Ok(true) => false,
                Err(StoreFailure::StalePlan) => return Err(StoreFailure::Busy.into()),
                Err(error) => return Err(error.into()),
            }
        };
        if current.recheck_requested() {
            return Err(StoreFailure::Busy.into());
        }
        let request = submission.request(self, |request| {
            Command::ConfigureTask(ConfigureTask {
                request,
                task,
                expected,
                setting: setting.clone(),
            })
        })?;
        let result = if matches!(setting, TaskSetting::Trackers(_)) {
            match self
                .shared
                .service
                .submit_trackers(request.clone(), batch.clone())
            {
                Err(ServiceError::Storage(StoreFailure::OutcomeUnknown)) => {
                    // Even a removal of the last tracker needs its exact
                    // attachment checked. Never resubmit an uncertain edit.
                    match store.prepare_trackers(request.clone(), batch) {
                        Ok(Admission::Replay(receipt)) => Ok(receipt),
                        _ => return Err(StoreFailure::OutcomeUnknown.into()),
                    }
                }
                other => other,
            }
        } else {
            self.shared.service.submit(request.clone())
        };
        if matches!(result, Err(ServiceError::Storage(StoreFailure::StalePlan))) {
            return Err(StoreFailure::Busy.into());
        }
        if withdraw
            && matches!(
                result,
                Ok(_) | Err(ServiceError::Storage(StoreFailure::OutcomeUnknown))
            )
            && let Err(error) = self
                .shared
                .playback
                .inhibit_sharing(self.scope.history(), current)
        {
            // An uncertain commit may already have withdrawn the old grant.
            self.shared.fail(error);
            return Err(StoreFailure::OutcomeUnknown.into());
        }
        self.accepted(request, None, result)
    }
}
