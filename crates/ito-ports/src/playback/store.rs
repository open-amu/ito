//! Playback authority belongs to one caller and one confirmed writer.
//! Retaining a file span or a piece does not retain that authority.

use crate::{acceptance::Scope, files::FileStore, store::StoreFailure};
use ito_domain::{Binding, ControlVersion, FileId, FileSpan, SelectionKey, TaskId};

/// Snapshot of the file coordinates and the writer permitted to serve them.
/// This value owns no lease and cannot authorize reads on its own. Keep the
/// original authenticated scope with it for the entire playback session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlaybackGrant {
    /// Full writer lifetime, including execution and session.
    pub binding: Binding,
    /// The currently confirmed choice, never a fallback under a pending edit.
    pub selection: SelectionKey,
    /// Coordinates of one selected payload, excluding adjacent files and padding.
    pub file: FileSpan,
    /// Invalidates old windows even if a pause and resume restore run intent.
    pub control_version: ControlVersion,
}

/// Read-only host authorization. The caller separately holds a physical
/// lease and verifies piece visibility before exposing any bytes.
pub trait PlaybackStore: FileStore {
    /// Check ownership, active writer, claims, confirmed membership and absence
    /// of unresolved controls in one snapshot. Unauthorized callers and files
    /// must not be retried under the same grant. On stale state reload the
    /// task. A frozen task or recovery barrier requires reconciliation first.
    fn playback_grant(
        &self,
        scope: Scope,
        task: TaskId,
        key: SelectionKey,
        file: FileId,
    ) -> Result<PlaybackGrant, StoreFailure>;

    /// Check the original caller and all coordinates again before delivery.
    /// Discard the pending result on any failure. Never substitute a renewed
    /// scope or silently change the writer or file for an existing window.
    fn recheck_playback(&self, scope: Scope, grant: PlaybackGrant) -> Result<(), StoreFailure> {
        let current = self.playback_grant(
            scope,
            grant.binding.attempt.execution.task,
            grant.selection,
            grant.file.file_id(),
        )?;
        if grant != current {
            return Err(StoreFailure::StalePlan);
        }
        Ok(())
    }
}
