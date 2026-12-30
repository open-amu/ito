//! The client names only file IDs. Derive layout and provenance from the
//! authenticated task. Replays keep their original selection across handoff.

use super::{ProfileClient, ProfileRequest};
use crate::{ControlVersion, FileId, FileManifest, Metainfo, ProfileError, Receipt, Task, TaskId};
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

    /// Read the verified layout before opening a writer. The returned
    /// file IDs are manifest-local. No name from the torrent becomes a path.
    pub fn layout(&self, task_id: TaskId) -> Result<FileManifest, ProfileError> {
        self.shared.call(|| {
            let task = self.task(task_id)?;
            Ok(self
                .metainfo(task_id)?
                .layout(manifest(&self.shared, &task)?)?)
        })
    }

    /// Commit the complete set under the observed control version.
    /// Replay the same IDs and version after a timeout. Pause a working
    /// writer before a change. If a denied write stopped its disk worker,
    /// a choice of surviving files can pass to the next writer without
    /// waiting for pause confirmation. A requested pause still holds.
    /// After retirement the first choice before dispatch can replace
    /// the inherited files without a writer.
    /// While paused, an unsent choice may be replaced up to the first dispatch.
    pub fn select(
        &self,
        key: ProfileRequest,
        task: TaskId,
        expected: ControlVersion,
        files: &[FileId],
    ) -> Result<Receipt, ProfileError> {
        self.shared.call(|| {
            let request = self.header(
                key,
                Command::Select(Select {
                    request: key.request_id(),
                    task,
                    expected,
                }),
            )?;
            if files.is_empty() || files.len() > MAX_TARGETS {
                return Err(StoreFailure::OutOfRange.into());
            }
            let _edit = self.shared.exclusive(task)?;
            let mut members = files.to_vec();
            members.sort_unstable_by_key(|file_id| file_id.get());
            if let Some(receipt) = self.shared.store.selection_receipt(request, &members)? {
                return Ok(receipt);
            }
            let current = self.task(task)?;
            if current.is_frozen() {
                return Err(StoreFailure::RecoveryRequired.into());
            }
            if current.desired() == ito_domain::Desired::Removed
                || matches!(current.creation(), ito_domain::Creation::Rejected(..))
            {
                return Err(StoreFailure::StalePlan.into());
            }
            current
                .check_command(task, expected)
                .map_err(ito_engine::PlanError::from)
                .map_err(ito_runtime::ServiceError::from)?;
            let info = self.metainfo(task)?;
            let manifest = manifest(&self.shared, &current)?;
            let input = if current.can_select_before_dispatch() {
                let queued = SelectionInput::before_dispatch(&info, manifest, &members)?;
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
                let mut choice = Selection::new(&layout, manifest, &members)
                    .map_err(|_| SourceError::Invalid)?;
                if let Some(latest) = current.latest_selection() {
                    choice = choice
                        .for_recheck(latest)
                        .map_err(|_| StoreFailure::OutOfRange)?;
                }
                SelectionInput::new(binding, choice)?
            };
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
                result => Ok(result?),
            }
        })
    }

    /// Supply verified metainfo once for a legacy task. The first scan
    /// must verify a selected piece before resuming an existing download.
    /// Repeating the identical input resolves an uncertain result.
    pub fn supply_metainfo(&self, task_id: TaskId, info: &Metainfo) -> Result<(), ProfileError> {
        self.shared.call(|| {
            let _edit = self.shared.exclusive(task_id)?;
            let task = self.task(task_id)?;
            let root = self.shared.root()?;
            self.shared.files(&root).supply_metainfo(
                self.scope,
                task_id,
                manifest(&self.shared, &task)?,
                info,
            )?;
            Ok(())
        })
    }
}
