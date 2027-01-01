//! Resolve the entire choice before admission. The stored addition remains
//! attributable to the application key after any later change of intent.

use super::ProfileClient;
use crate::torrent::FIRST;
use crate::{ControlVersion, FileId, HostTaskId, ProfileError, StoreFailure, TaskId, Torrent};
use ito_domain::Start;
use ito_ports::files::{InitialSelection, MAX_TARGETS, SelectionInput};
use ito_runtime::AddInput;
use std::{num::NonZeroU64, path::PathBuf};

/// Choose all payloads or a nonempty set of their IDs. Padding cannot be selected.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum FileChoice {
    /// All payloads. The same admission limit applies as for an explicit list.
    All,
    /// Complete set of wanted files. Order is immaterial.
    Only(Vec<FileId>),
}

/// Initial choice and desired state. Defaults to running all files.
///
/// ```
/// use ito_profile::{AddOptions, FileChoice};
/// let options = AddOptions::new(FileChoice::All).paused();
/// ```
#[derive(Clone, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct AddOptions {
    files: FileChoice,
    start: Start,
    sharing: crate::SharingPolicy,
    output: Option<PathBuf>,
}

impl std::fmt::Debug for AddOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddOptions")
            .field("files", &self.files)
            .field("start", &self.start)
            .field("sharing", &self.sharing)
            .finish_non_exhaustive()
    }
}

impl Default for AddOptions {
    fn default() -> Self {
        Self::new(FileChoice::All)
    }
}

impl AddOptions {
    /// Run the chosen set as soon as the writer can start.
    pub fn new(files: FileChoice) -> Self {
        Self {
            files,
            start: Start::Run,
            sharing: crate::SharingPolicy::Disabled,
            output: None,
        }
    }

    /// Choose a directory registered at startup. The default applies only
    /// when omitted. A replay must select the original physical directory.
    #[must_use]
    pub fn output(mut self, path: PathBuf) -> Self {
        self.output = Some(path);
        self
    }

    /// Reserve the full choice without starting a writer.
    #[must_use]
    pub fn paused(mut self) -> Self {
        self.start = Start::Paused;
        self
    }

    /// Include the policy in the original addition. A replay must name
    /// this same policy even after a later change. Defaults to disabled.
    #[must_use]
    pub fn sharing(mut self, policy: crate::SharingPolicy) -> Self {
        self.sharing = policy;
        self
    }

    fn resolve(
        self,
        host_task_id: HostTaskId,
        torrent: &Torrent,
    ) -> Result<InitialSelection, ProfileError> {
        let sharing = super::sharing::managed(&self.sharing)?;
        let all_files = self.files == FileChoice::All;
        let members = match self.files {
            FileChoice::All => {
                if torrent.files().len() > MAX_TARGETS {
                    return Err(StoreFailure::OutOfRange.into());
                }
                torrent.files().iter().map(|file| file.file_id).collect()
            }
            FileChoice::Only(files) => files,
        };
        if members.is_empty() || members.len() > MAX_TARGETS {
            return Err(StoreFailure::OutOfRange.into());
        }
        Ok(InitialSelection {
            host_task_id,
            start: self.start,
            sharing,
            all_files,
            input: SelectionInput::before_dispatch(&torrent.info, FIRST, &members)?,
            metainfo: torrent.info.bytes.clone().with_names(torrent.names.clone()),
        })
    }
}

/// The original committed addition, independent of the task's current state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct AddReceipt {
    /// Use this task ID for subsequent calls.
    pub task: TaskId,
    /// Version accepted at creation.
    pub control_version: ControlVersion,
    /// Projection revision of the original addition.
    pub revision: ito_domain::Revision,
    /// Position of the first event, even after trimming.
    pub sequence: NonZeroU64,
}

#[cfg_attr(feature = "bindings", uniffi::export)]
impl ProfileClient {
    /// Add a torrent in one transaction. Save your application key before
    /// calling. Retry with the same key, torrent and options after interruption.
    /// A later removal leaves this receipt intact. To download again choose a new key.
    pub fn add(
        &self,
        host_task_id: HostTaskId,
        torrent: &Torrent,
        mut options: AddOptions,
    ) -> Result<AddReceipt, ProfileError> {
        self.shared.ensure_open()?;
        let output = options.output.take();
        let mut input = AddInput::new(
            self.scope,
            options.resolve(host_task_id, torrent)?,
            &torrent.sources,
        );
        let mut inserted = None;
        self.shared.call(|| {
            let roots = self.shared.roots()?;
            let root = &roots.select(output.as_deref())?.root;
            let receipt = self.shared.files(root).add(&mut input, |access| {
                self.shared.source_vault(access, &mut inserted)
            })?;
            Ok(AddReceipt {
                task: receipt.task,
                control_version: receipt.control_version,
                revision: receipt.revision,
                sequence: receipt.sequence,
            })
        })
    }
}
