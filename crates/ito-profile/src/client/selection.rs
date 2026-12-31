//! The client names only file IDs. Derive layout and provenance from the
//! authenticated task. Replays keep their original selection across handoff.

use super::{ProfileClient, intent::check_version, request::Submission};
use crate::{ControlVersion, FileId, Metainfo, ProfileError, Task, TaskId};
use ito_domain::{ManifestId, Selection};
use ito_ports::{
    acceptance::{Command, Select},
    files::{MAX_TARGETS, SelectionInput},
    sources::SourceError,
    store::StoreFailure,
};

pub(crate) fn manifest(shared: &crate::Shared, task: &Task) -> Result<ManifestId, ProfileError> {
    match task.latest_selection() {
        Some(key) => Ok(key.manifest_id),
        None => {
            let existing = shared
                .store
                .registration_manifest(shared.store.history(), task.execution())?;
            existing
                .or_else(|| ManifestId::new(task.execution().task.get()))
                .ok_or(StoreFailure::OutOfRange.into())
        }
    }
}

impl ProfileClient {
    fn metainfo(&self, task_id: TaskId) -> Result<Metainfo, ProfileError> {
        let root = self.shared.root()?;
        let bytes = self
            .shared
            .files(&root)
            .load_metainfo(self.scope, task_id)?
            .ok_or(ProfileError::Missing)?;
        let (info, _) = Metainfo::extract(bytes.bytes())?;
        if info.metainfo_bytes().content_id() != bytes.content_id() {
            return Err(StoreFailure::Corrupt.into());
        }
        Ok(info)
    }

    /// Request this complete set of files. A duplicate choice, including
    /// one still waiting for readback, leaves the control version unchanged.
    pub fn select(
        &self,
        task: TaskId,
        expected: Option<ControlVersion>,
        files: &[FileId],
    ) -> Result<ControlVersion, ProfileError> {
        self.shared.ensure_open()?;
        if files.is_empty() || files.len() > MAX_TARGETS {
            return Err(StoreFailure::OutOfRange.into());
        }
        let mut members = files.to_vec();
        members.sort_unstable_by_key(|file_id| file_id.get());
        self.selection(task, expected, Some(&members))
    }

    /// Ask a paused writer to verify the current selection again. The
    /// writer must first settle earlier actions and confirm its pause.
    pub fn recheck(&self, task: TaskId) -> Result<ControlVersion, ProfileError> {
        self.selection(task, None, None)
    }

    fn selection(
        &self,
        task: TaskId,
        expected: Option<ControlVersion>,
        members: Option<&[FileId]>,
    ) -> Result<ControlVersion, ProfileError> {
        let mut submission = Submission::default();
        self.shared.call(|| {
            let _edit = self.shared.exclusive(task)?;
            let (current, requested) = self
                .shared
                .store
                .requested_files(self.scope, task)?
                .ok_or(ProfileError::Missing)?;
            let expected = check_version(&current, expected)?;
            if current.desired() == ito_domain::Desired::Removed
                || matches!(current.creation(), ito_domain::Creation::Rejected(..))
            {
                return Err(StoreFailure::StalePlan.into());
            }
            if members == Some(requested.as_slice()) {
                return Ok(expected);
            }
            if current.is_frozen() {
                return Err(StoreFailure::RecoveryRequired.into());
            }
            let members = match members {
                Some(files) => files,
                None if current.desired() != ito_domain::Desired::Paused
                    || requested.is_empty() =>
                {
                    return Err(StoreFailure::InvalidPlan.into());
                }
                None if !current.can_select_before_dispatch()
                    && !current.writers().all_paused() =>
                {
                    return Err(StoreFailure::InvalidPlan.into());
                }
                None if !current.can_select_before_dispatch()
                    && matches!(
                        current.selection(),
                        Some(ito_domain::SelectionStatus::Pending(_))
                    ) =>
                {
                    return Err(StoreFailure::Busy.into());
                }
                None => &requested,
            };
            let info = self.metainfo(task)?;
            let manifest = manifest(&self.shared, &current)?;
            let input = if current.can_select_before_dispatch() {
                let queued = SelectionInput::before_dispatch(&info, manifest, members)?;
                match current.latest_selection() {
                    Some(latest) if !current.inherited_selection() => {
                        queued.replace_before_dispatch(latest)?
                    }
                    Some(_) | None => queued,
                }
            } else {
                let binding = current
                    .writers()
                    .bindings()
                    .next()
                    .ok_or(StoreFailure::Busy)?;
                let layout = info.layout(manifest)?;
                let mut choice =
                    Selection::new(&layout, manifest, members).map_err(|_| SourceError::Invalid)?;
                if let Some(latest) = current.latest_selection() {
                    choice = choice
                        .for_recheck(latest)
                        .map_err(|_| StoreFailure::OutOfRange)?;
                }
                SelectionInput::new(binding, choice)?
            };
            let request = submission.request(self, |request| {
                Command::Select(Select {
                    request,
                    task,
                    expected,
                })
            })?;
            let root = self.shared.root()?;
            let files = self.shared.files(&root);
            match files.select(request, input) {
                // A flush or first dispatch changed the facts. Rebuild both
                // layout and binding instead of resending the previous plan.
                Err(ito_runtime::ServiceError::Storage(
                    StoreFailure::StalePlan | StoreFailure::UnmatchedBinding,
                )) if self.task(task)?.revision() != current.revision() => {
                    Err(StoreFailure::Busy.into())
                }
                Err(ito_runtime::ServiceError::Planning(ito_engine::PlanError::Domain(
                    ito_domain::DomainError::NotReady,
                ))) => Err(StoreFailure::Busy.into()),
                result => self.accepted(request, Some(members), result),
            }
        })
    }
}
