//! The grant is fixed for a client lifetime. Retry keys outlive grants,
//! but cannot cross a restore or silently target another principal.

#[cfg(test)]
mod names;
mod request;
mod selection;
pub use request::ProfileRequest;
pub(crate) use selection::manifest;

use crate::{ControlVersion, Metainfo, ProfileError, Receipt, Shared, SourceList, Task, TaskId};
use ito_domain::{DomainError, Download, OutputId, SourceId};
use ito_engine::PlanError;
use ito_ports::{
    acceptance::{Command, Create, EngineService, Pause, Remove, Resume, Scope},
    files::{FileKind, Target},
    store::StoreFailure,
};
use ito_runtime::ServiceError;
use std::{num::NonZeroU32, sync::Arc};

/// A copyable grant to one principal's local profile. Clone to share
/// the same authorization. Acquiring another grant revokes the old one.
/// Dropping this handle never removes a task or closes the host.
///
/// ```
/// use ito_profile::ProfileClient;
/// fn grant(client: &ProfileClient) -> ProfileClient { client.clone() }
/// ```
/// ```compile_fail
/// use ito_profile::ProfileClient;
/// fn replace(client: &mut ProfileClient, other: &ProfileClient) { client.scope = other.scope(); }
/// ```
#[derive(Clone)]
pub struct ProfileClient {
    pub(crate) shared: Arc<Shared>,
    pub(crate) scope: Scope,
}

impl ProfileClient {
    /// Grant under which all operations are checked again by the store.
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// Issue one new key. First submission must occur within 24 hours.
    /// Accepted receipts remain replayable after expiration.
    pub fn request(&self) -> Result<ProfileRequest, ProfileError> {
        self.shared.call(|| {
            const TTL: NonZeroU32 = NonZeroU32::new(86_400).expect("one day");
            let window = self.shared.store.issue_window(self.scope, TTL)?;
            ProfileRequest::from_window(window).ok_or(StoreFailure::OutOfRange.into())
        })
    }

    /// Read one visible task. Missing and unauthorized task IDs are indistinguishable.
    pub(crate) fn task(&self, task: TaskId) -> Result<Task, ProfileError> {
        self.shared.ensure_open()?;
        self.shared
            .service
            .task(self.scope, task)?
            .ok_or(ProfileError::Missing)
    }

    /// Look up an uncertain submission. Absence never authorizes a different key.
    pub fn receipt(&self, key: ProfileRequest) -> Result<Option<Receipt>, ProfileError> {
        self.shared.call(|| {
            if key.window().history != self.scope.history() {
                return Err(StoreFailure::WrongEpoch.into());
            }
            Ok(self.shared.service.receipt(self.scope, key.request_id())?)
        })
    }

    /// Commit an extracted torrent and all its sources. A nonempty source
    /// list requires a key provider. On failure never retry without it.
    pub fn create(
        &self,
        key: ProfileRequest,
        info: &Metainfo,
        sources: &SourceList,
    ) -> Result<Receipt, ProfileError> {
        self.shared.ensure_open()?;
        let named = info
            .metainfo_bytes()
            .clone()
            .with_names(Arc::new(info.names()?));
        self.shared.call(|| {
            let request = self.header(
                key,
                Command::Create(Create {
                    request: key.request_id(),
                    download: Download {
                        source: SourceId::new(key.request_id().get())
                            .ok_or(StoreFailure::OutOfRange)?,
                        output: OutputId::new(key.request_id().get())
                            .ok_or(StoreFailure::OutOfRange)?,
                    },
                }),
            )?;
            let root = self.shared.root()?;
            let files = self.shared.files(&root);
            let targets = [
                Target {
                    path: "edge".into(),
                    kind: FileKind::Boundary,
                },
                Target {
                    path: "checkpoint".into(),
                    kind: FileKind::Control,
                },
            ];
            let bytes = &named;
            if sources.entries().is_empty() {
                Ok(files.create_with_metainfo(request, &targets, bytes)?)
            } else {
                let vault = self.shared.vault()?;
                Ok(files
                    .sources(&vault)
                    .create_with_metainfo(request, &targets, sources, bytes)?)
            }
        })
    }

    /// Commit a pause. Observe the writer independently for physical quiescence.
    pub fn pause(
        &self,
        key: ProfileRequest,
        task: TaskId,
        expected: ControlVersion,
    ) -> Result<Receipt, ProfileError> {
        self.submit(
            task,
            key,
            Command::Pause(Pause {
                request: key.request_id(),
                task,
                expected,
            }),
        )
    }

    /// Request progress. Wait for a paused scan to retire within the call
    /// budget. Network conditions and file verification still apply.
    pub fn resume(
        &self,
        key: ProfileRequest,
        task: TaskId,
        expected: ControlVersion,
    ) -> Result<Receipt, ProfileError> {
        self.submit(
            task,
            key,
            Command::Resume(Resume {
                request: key.request_id(),
                task,
                expected,
            }),
        )
    }

    /// Commit removal. The host stops the writer and releases the claim
    /// only after the last reader closes. Existing data stays on disk.
    pub fn remove(
        &self,
        key: ProfileRequest,
        task: TaskId,
        expected: ControlVersion,
    ) -> Result<Receipt, ProfileError> {
        self.submit(
            task,
            key,
            Command::Remove(Remove {
                request: key.request_id(),
                task,
                expected,
            }),
        )
    }

    fn submit(
        &self,
        task: TaskId,
        key: ProfileRequest,
        command: Command,
    ) -> Result<Receipt, ProfileError> {
        self.shared.call(|| {
            let request = self.header(key, command)?;
            let _edit = self.shared.exclusive(task)?;
            match self.shared.service.submit(request) {
                // A paused scan cannot resume on its partial picker. Drop
                // this edit so retirement can hand off the same intent.
                Err(ServiceError::Planning(PlanError::Domain(DomainError::NotReady)))
                    if matches!(command, Command::Resume(_)) =>
                {
                    Err(StoreFailure::Busy.into())
                }
                Err(ServiceError::Storage(StoreFailure::StalePlan)) => {
                    Err(StoreFailure::Busy.into())
                }
                result => Ok(result?),
            }
        })
    }
}
