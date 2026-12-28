//! A refused request never consumes an earlier confirmation or gives back
//! its version. A restored writer must verify its priorities independently.

mod history;
mod outcome;

use super::{Creation, DomainError, Task};
use crate::{ControlVersion, Selection, SelectionKey, SelectionVersion, TaskId};
pub use history::SelectionHistory;

/// Compact status for task snapshots. The potentially large manifest and
/// member set are loaded separately only by selection operations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SelectionStatus {
    /// Keep the payload barrier closed.
    Pending(SelectionKey),
    /// Exact priority readback accepted. This alone is not a read permit.
    Confirmed(SelectionKey),
}

impl SelectionStatus {
    /// The effective choice may precede the most recently accepted request.
    pub const fn key(self) -> SelectionKey {
        match self {
            Self::Pending(key) | Self::Confirmed(key) => key,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Head {
    latest: SelectionKey,
    stage: Stage,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    Inherited,
    Pending {
        version: SelectionVersion,
        previous: Option<SelectionVersion>,
    },
    Settled(Option<SelectionVersion>),
}

impl Head {
    fn key(self, selection_version: SelectionVersion) -> SelectionKey {
        SelectionKey {
            selection_version,
            ..self.latest
        }
    }

    fn confirmed(self) -> Option<SelectionVersion> {
        match self.stage {
            Stage::Inherited => None,
            Stage::Pending { previous, .. } => previous,
            Stage::Settled(version) => version,
        }
    }

    pub(super) fn inherit(self) -> Self {
        let version = match self.stage {
            Stage::Pending { version, .. } | Stage::Settled(Some(version)) => version,
            Stage::Inherited | Stage::Settled(None) => return self,
        };
        Self {
            stage: Stage::Pending {
                version,
                previous: None,
            },
            ..self
        }
    }

    pub(super) fn retired(manifest_id: crate::ManifestId) -> Self {
        Self {
            stage: Stage::Inherited,
            ..Self::restart(manifest_id)
        }
    }

    pub(super) fn dispatched(self) -> Self {
        match self.stage {
            Stage::Inherited => Self::restart(self.latest.manifest_id),
            Stage::Pending { .. } | Stage::Settled(_) => self,
        }
    }

    pub(super) fn restart(manifest_id: crate::ManifestId) -> Self {
        let selection_version = SelectionVersion::INITIAL;
        Self {
            latest: SelectionKey {
                manifest_id,
                selection_version,
            },
            stage: Stage::Pending {
                version: selection_version,
                previous: None,
            },
        }
    }

    fn request(current: Option<Self>, key: SelectionKey) -> Result<Self, DomainError> {
        let required = match current {
            None => SelectionVersion::INITIAL,
            Some(head) => {
                if head.latest.manifest_id != key.manifest_id {
                    return Err(DomainError::ManifestChanged);
                }
                match head.stage {
                    Stage::Inherited => SelectionVersion::INITIAL,
                    Stage::Pending { .. } => return Err(DomainError::NotReady),
                    Stage::Settled(Some(confirmed)) if confirmed == key.selection_version => {
                        return Err(DomainError::UnchangedIntent);
                    }
                    Stage::Settled(_) => head.latest.selection_version.next()?,
                }
            }
        };
        if key.selection_version != required {
            return Err(DomainError::SelectionConflict);
        }
        Ok(Self {
            latest: key,
            stage: Stage::Pending {
                version: required,
                previous: current.and_then(Self::confirmed),
            },
        })
    }
}

impl Task {
    /// Pending choice, or the effective confirmation after a refusal.
    /// No effective choice does not imply that version one is available.
    pub fn selection(&self) -> Option<SelectionStatus> {
        let head = self.selection?;
        match head.stage {
            Stage::Inherited => Some(SelectionStatus::Pending(head.latest)),
            Stage::Pending { version, .. } => Some(SelectionStatus::Pending(head.key(version))),
            Stage::Settled(version) => version.map(|v| SelectionStatus::Confirmed(head.key(v))),
        }
    }

    /// Highest accepted request, including rejected and superseded choices.
    /// Until an unsent successor accepts a choice its inherited files are
    /// the default for version one.
    pub fn latest_selection(&self) -> Option<SelectionKey> {
        self.selection.map(|head| head.latest)
    }

    /// Last valid readback, retained while a replacement is pending.
    /// This does not grant read access or lift a payload barrier.
    pub fn confirmed_selection(&self) -> Option<SelectionKey> {
        let head = self.selection?;
        Some(head.key(head.confirmed()?))
    }

    /// Accept a new choice without resuming a paused writer. Serialize
    /// requests until the earlier choice is confirmed or definitively refused.
    pub fn select(
        &self,
        task: TaskId,
        expected: ControlVersion,
        choice: &Selection,
    ) -> Result<Self, DomainError> {
        self.check_command(task, expected)?;
        if !self.can_select_before_dispatch()
            && (self.is_frozen()
                || self.rechecking()
                || !matches!(self.creation(), Creation::Bound(..)))
        {
            return Err(DomainError::NotReady);
        }
        Ok(Self {
            selection: Some(Head::request(self.selection, choice.key())?),
            control_version: expected.next().ok_or(DomainError::VersionExhausted)?,
            ..self.next_revision()?
        })
    }

    /// Before the first send, a retired writer's choice is a default.
    /// Only one explicit initial choice may be queued per execution.
    /// Storage must also authenticate the file layout against metainfo.
    pub fn can_select_before_dispatch(&self) -> bool {
        self.creation() == Creation::Ready
            && self.last_attempt().is_none()
            && self
                .selection
                .is_none_or(|head| head.stage == Stage::Inherited)
            && !self.is_frozen()
    }
}
