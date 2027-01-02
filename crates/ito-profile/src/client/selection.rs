//! The client names only file IDs. Derive layout and provenance from the
//! authenticated task. Replays keep their original selection across handoff.

use super::{ProfileClient, intent::check_version, request::Submission};
use crate::{ControlVersion, FileId, Metainfo, ProfileError, Task, TaskId};
use ito_domain::{ManifestId, Selection};
use ito_ports::{
    acceptance::{Command, Select},
    files::SelectionInput,
    sources::{MetainfoBytes, SourceError},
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

pub(super) fn parse_metainfo(bytes: MetainfoBytes) -> Result<Metainfo, ProfileError> {
    let (info, _) = Metainfo::extract(bytes.bytes())?;
    if info.metainfo_bytes().content_id() != bytes.content_id() {
        return Err(StoreFailure::Corrupt.into());
    }
    Ok(info)
}

impl ProfileClient {
    fn metainfo(&self, task_id: TaskId) -> Result<Metainfo, ProfileError> {
        let root = self.shared.output(task_id)?.root;
        let bytes = self
            .shared
            .files(&root)
            .load_metainfo(self.scope, task_id)?
            .ok_or(ProfileError::Missing)?;
        parse_metainfo(bytes)
    }
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl ProfileClient {
    /// Request this complete set of files. A duplicate choice, including
    /// one still waiting for readback, leaves the control version unchanged.
    pub fn select(
        &self,
        task: TaskId,
        expected: Option<ControlVersion>,
        files: &[FileId],
    ) -> Result<ControlVersion, ProfileError> {
        self.shared.ensure_open()?;
        if files.is_empty() {
            return Err(StoreFailure::OutOfRange.into());
        }
        let mut members = files.to_vec();
        members.sort_unstable_by_key(|file_id| file_id.get());
        if members.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(StoreFailure::InvalidPlan.into());
        }
        self.selection(task, expected, Some(&members))
    }

    /// Request fresh verification of every selected piece. After exclusive
    /// handoff this may create new files for missing selected members.
    /// A paused task stays paused. Repeat while pending to get its version.
    pub fn recheck(&self, task: TaskId) -> Result<ControlVersion, ProfileError> {
        self.selection(task, None, None)
    }
}

impl ProfileClient {
    fn request_recheck(
        &self,
        submission: &mut Submission,
        task: TaskId,
        expected: ControlVersion,
    ) -> Result<ControlVersion, ProfileError> {
        use ito_ports::{
            acceptance::{EngineService, Recheck},
            sources::{MetainfoStatus, MetainfoStore},
        };
        let store = &self.shared.store;
        if matches!(
            store.metainfo_status(store.history(), task)?,
            MetainfoStatus::Absent | MetainfoStatus::Legacy
        ) {
            return Err(ProfileError::Missing);
        }
        let request = submission.request(self, |request| {
            Command::Recheck(Recheck {
                request,
                task,
                expected,
            })
        })?;
        match self.shared.service.submit(request.clone()) {
            Err(ito_runtime::ServiceError::Planning(ito_engine::PlanError::Domain(
                ito_domain::DomainError::NotReady | ito_domain::DomainError::UnchangedIntent,
            )))
            | Err(ito_runtime::ServiceError::Storage(StoreFailure::StalePlan)) => {
                Err(StoreFailure::Busy.into())
            }
            result => self.accepted(request, None, result),
        }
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
            let Some(members) = members else {
                if requested.is_empty() {
                    return Err(StoreFailure::InvalidPlan.into());
                }
                if current.recheck_requested() {
                    return Ok(expected);
                }
                return self.request_recheck(&mut submission, task, expected);
            };
            let input = self.selection_input(&current, members)?;
            let request = submission.request(self, |request| {
                Command::Select(Select {
                    request,
                    task,
                    expected,
                })
            })?;
            let root = self.shared.output(task)?.root;
            let files = self.shared.files(&root);
            match files.select(request.clone(), input) {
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

    pub(crate) fn selection_input(
        &self,
        current: &Task,
        members: &[FileId],
    ) -> Result<SelectionInput, ProfileError> {
        let info = self.metainfo(current.execution().task)?;
        let manifest = manifest(&self.shared, current)?;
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
        Ok(input)
    }
}
