//! A cached coordinate never proves authority. Each delivery must still
//! belong to the same caller, intent, selection and physical source.

use crate::{
    acceptance::Scope,
    files::{FileStore, Manifest, Payload},
    store::{CommitPlan, StoreFailure},
};
use alloc::vec::Vec;
use ito_domain::{
    Binding, ControlVersion, Execution, FileId, FileSpan, Selection, SelectionKey, TaskId,
};

/// An installed picker and an unsent claim require different physical guards.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackSource {
    /// Only this writer can establish possession through the driver.
    Writer(Binding),
    /// An inherited file covered by its seal. Lock the group and verify
    /// every requested piece before delivering bytes.
    Direct(Execution),
}

/// One file under the original authenticated scope. This value owns no
/// physical lease and cannot authorize reads on its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlaybackGrant {
    /// A source change requires a new grant even under the same user intent.
    pub source: PlaybackSource,
    /// Current writer confirmation or inherited default in this execution.
    pub selection: SelectionKey,
    /// Coordinates of one selected payload, excluding adjacent files and padding.
    pub file: FileSpan,
    /// Invalidates old windows even if a pause and resume restore run intent.
    pub control_version: ControlVersion,
}

impl PlaybackGrant {
    /// Full lifetime of the current output claim.
    pub fn execution(self) -> Execution {
        match self.source {
            PlaybackSource::Writer(binding) => binding.attempt.execution,
            PlaybackSource::Direct(owner) => owner,
        }
    }

    /// Reject direct authority at every driver boundary.
    pub fn binding(self) -> Result<Binding, StoreFailure> {
        match self.source {
            PlaybackSource::Writer(binding) => Ok(binding),
            PlaybackSource::Direct(_) => Err(StoreFailure::StalePlan),
        }
    }
}

/// The caller separately holds a physical lease and verifies whole pieces.
pub trait PlaybackStore: FileStore {
    /// Check ownership, source, claims, and membership in one snapshot.
    /// Unauthorized callers and files must not be retried under the same grant.
    /// On stale state reload the task. A frozen task or recovery barrier
    /// requires reconciliation first.
    fn playback_grant(
        &self,
        scope: Scope,
        task: TaskId,
        key: SelectionKey,
        file: FileId,
    ) -> Result<PlaybackGrant, StoreFailure>;

    /// Resolve the entire direct group against live claims. Recheck the
    /// grant after acquiring physical exclusion. A writer grant is stale.
    fn direct_files(
        &self,
        scope: Scope,
        grant: PlaybackGrant,
    ) -> Result<(Selection, Manifest, Vec<Payload>), StoreFailure>;

    /// Commit the proposed withdrawal only for this task and a piece of
    /// this file. Recheck scope, grant, expected snapshot and claim.
    /// A failed path audit is not evidence. On conflict or lost acknowledgement
    /// reread the same execution. Never apply a report to a later writer.
    fn invalidate_completion(
        &self,
        scope: Scope,
        grant: PlaybackGrant,
        plan: CommitPlan,
    ) -> Result<(), StoreFailure>;

    /// Publish a successful whole-group audit under the original direct
    /// grant, matching request and claim. The caller keeps its pins through
    /// commit. On conflict or lost reply reread the original request.
    fn finish_recheck(
        &self,
        scope: Scope,
        grant: PlaybackGrant,
        plan: CommitPlan,
    ) -> Result<(), StoreFailure>;

    /// Recheck the original caller and all coordinates before delivery.
    /// Discard the pending result on any failure. Never substitute a renewed
    /// scope or silently change the source or file for an existing window.
    fn recheck_playback(&self, scope: Scope, grant: PlaybackGrant) -> Result<(), StoreFailure> {
        let current = self.playback_grant(
            scope,
            grant.execution().task,
            grant.selection,
            grant.file.file_id(),
        )?;
        if grant != current {
            return Err(StoreFailure::StalePlan);
        }
        Ok(())
    }
}
