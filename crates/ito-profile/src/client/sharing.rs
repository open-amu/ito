//! Serialize the acceptance and local withdrawal with each new send
//! grant. A stored policy never authorizes a driver call by itself.

use super::{ProfileClient, intent::check_version, request::Submission};
use crate::{ControlVersion, ProfileError, ServiceError, SharingPolicy, StoreFailure, TaskId};
use ito_ports::{
    acceptance::{Command, ConfigureSharing, EngineService},
    sharing::SharingIntent,
};

#[cfg(test)]
mod tests;

pub(super) fn managed(policy: &SharingPolicy) -> Result<SharingIntent, ProfileError> {
    let intent = SharingIntent::new(policy);
    intent
        .managed()
        .then_some(intent)
        .ok_or(ProfileError::UnsupportedSharing)
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl ProfileClient {
    /// Set the upload policy, even while queued or paused. This commits the
    /// intent only. Observe the upload state separately in the task view.
    /// Only Disabled and DuringDownload are supported. A pending explicit
    /// recheck must resolve before a change can advance the control version.
    pub fn configure_sharing(
        &self,
        task: TaskId,
        policy: SharingPolicy,
        expected: Option<ControlVersion>,
    ) -> Result<ControlVersion, ProfileError> {
        self.shared.ensure_open()?;
        let policy = managed(&policy)?;
        let mut submission = Submission::default();
        self.shared.call(|| {
            let _edit = self.shared.exclusive(task)?;
            let current = self.task(task)?;
            let expected = check_version(&current, expected)?;
            current
                .check_command(task, expected)
                .map_err(crate::PlanError::from)
                .map_err(ServiceError::from)?;
            let original = self
                .shared
                .store
                .sharing_policy(self.scope, task, expected)?;
            if policy == original {
                return Ok(expected);
            }
            if current.recheck_requested() {
                return Err(StoreFailure::Busy.into());
            }
            let request = submission.request(self, |request| {
                Command::ConfigureSharing(ConfigureSharing {
                    request,
                    task,
                    expected,
                    policy,
                })
            })?;
            let result = self.shared.service.submit(request);
            if matches!(result, Err(ServiceError::Storage(StoreFailure::StalePlan))) {
                return Err(StoreFailure::Busy.into());
            }
            if original != SharingIntent::default()
                && matches!(
                    result,
                    Ok(_) | Err(ServiceError::Storage(StoreFailure::OutcomeUnknown))
                )
            {
                // Even an uncertain edit can have withdrawn the old right.
                // Never retry the command on a post-commit refusal.
                if let Err(error) = self
                    .shared
                    .playback
                    .inhibit_sharing(self.scope.history(), &current)
                {
                    self.shared.fail(error);
                    return Err(StoreFailure::OutcomeUnknown.into());
                }
            }
            self.accepted(request, None, result)
        })
    }
}
