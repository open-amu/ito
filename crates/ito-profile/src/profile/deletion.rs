//! The profile owner confirms a scoped inventory. A normal client can only review it.

#[cfg(test)]
mod tests;

use super::ManagedProfile;
use crate::{
    ControlVersion, DeletionKey, DeletionPhase, FileId, ProfileClient, ProfileError, ServiceError,
    Shared, StoreFailure, Task, TaskId, client::Submission,
};
use ito_ports::{
    acceptance::{Command, Remove, Request},
    files::{FileIdentity, Payload},
};
use ito_runtime::Deletion;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// Immutable list of registered names, including files no longer selected.
/// The caller retains this snapshot until dropping it. It holds no file
/// lock and cannot authorize removal without its original profile owner.
///
/// ```
/// use ito_profile::DeletionReview;
/// fn count(list: &DeletionReview) -> usize { list.files().count() }
/// ```
/// ```compile_fail
/// use ito_profile::DeletionReview;
/// fn redirect(list: &mut DeletionReview) { list.files.clear(); }
/// ```
#[must_use]
pub struct DeletionReview {
    client: ProfileClient,
    task: Task,
    root: FileIdentity,
    output: PathBuf,
    files: Vec<Payload>,
    request: OnceLock<Request>,
}

impl DeletionReview {
    /// Task the owner is asked to remove.
    pub fn task(&self) -> TaskId {
        self.task.execution().task
    }

    /// Original intent version. Any intervening edit requires another review.
    pub fn control_version(&self) -> ControlVersion {
        self.task.control_version()
    }

    /// Registered output directory for the reviewed files. For display
    /// only. This spelling grants no authority and holds no directory lock.
    pub fn output(&self) -> &Path {
        &self.output
    }

    /// Registered relative paths in file order. A renamed or replaced
    /// object will be skipped. Paths are never accepted as deletion input.
    pub fn files(&self) -> impl Iterator<Item = (FileId, &str)> {
        self.files.iter().filter_map(|item| {
            item.saved
                .as_ref()
                .map(|saved| (item.file_id, saved.path.as_str()))
        })
    }

    fn request(&self) -> Result<Request, ProfileError> {
        if let Some(request) = self.request.get() {
            return Ok(request.clone());
        }
        let request = Submission::default().request(&self.client, |request| {
            Command::Remove(Remove {
                request,
                task: self.task(),
                expected: self.control_version(),
            })
        })?;
        Ok(self.request.get_or_init(|| request).clone())
    }
}

fn entry(shared: &Shared) -> Deletion<'_, ito_sqlite::SqliteStore> {
    Deletion::new(&*shared.store, shared.store.history(), &shared.scheduler)
}

impl ProfileClient {
    /// Request the exact allocation list for separate confirmation.
    pub fn deletion_review(&self, task: TaskId) -> Result<DeletionReview, ProfileError> {
        self.shared.call(|| {
            let (task, token, files) = entry(&self.shared).review(self.scope, task)?;
            let output = self.shared.roots()?.by_token(token)?.path.clone();
            self.shared.ensure_open()?;
            Ok(DeletionReview {
                client: self.clone(),
                task,
                root: token,
                output,
                files,
                request: OnceLock::new(),
            })
        })
    }

    /// Per-file progress, including skipped and uncertain items. An empty
    /// result means there is no cleanup record. No released names are returned.
    pub fn deletion_status(
        &self,
        task: TaskId,
    ) -> Result<Vec<(DeletionKey, DeletionPhase)>, ProfileError> {
        self.shared
            .call(|| Ok(entry(&self.shared).status(self.scope, task)?))
    }
}

impl ManagedProfile {
    /// Confirm the entire reviewed set. Acceptance stops new use and
    /// authorizes cleanup after release. Inspect [ProfileClient::deletion_status]
    /// for each outcome. Reusing this review can only replay the same command.
    pub fn delete(&self, review: &DeletionReview) -> Result<ControlVersion, ProfileError> {
        if !Arc::ptr_eq(&self.shared, &review.client.shared) {
            return Err(StoreFailure::Unauthorized.into());
        }
        self.shared.call(|| {
            let _edit = self.shared.exclusive(review.task())?;
            let request = review.request()?;
            match entry(&self.shared).delete(request.clone(), &review.task, &review.files) {
                Ok(receipt) => Ok(receipt.control_version),
                Err(ServiceError::Storage(StoreFailure::StalePlan)) => {
                    // The same version can have a newer checkpoint. Only
                    // retry if the reviewed inventory is still exact.
                    let (current, root, files) =
                        entry(&self.shared).review(request.scope, review.task())?;
                    if current.control_version() != review.control_version()
                        || root != review.root
                        || files != review.files
                    {
                        return Err(StoreFailure::StalePlan.into());
                    }
                    Err(StoreFailure::Busy.into())
                }
                Err(error) => Err(error.into()),
            }
        })
    }
}
