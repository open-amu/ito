//! Every delivery needs a fresh, coherent decision about the caller, source
//! and selected file. A prior decision requires the same committed snapshot.

mod decision;
mod direct;
mod selection;
mod spans;

use crate::{Result, SqliteStore, StoreError, authority, control, projection, recovery};
use ito_domain::{
    Creation, Desired, ExecutionId, FileId, Selection, SelectionKey, SelectionStatus,
    SelectionVersion, Task, TaskId,
};
use ito_ports::{
    acceptance::Scope,
    files::{Manifest, Payload},
    playback::{PlaybackGrant, PlaybackSource, PlaybackStore},
    store::{Claim, CommitPlan, StoreFailure},
};
use rusqlite::Connection;

pub(super) use decision::Decision;
pub(super) use spans::Spans;

impl PlaybackStore for SqliteStore {
    fn playback_grant(
        &self,
        scope: Scope,
        task: TaskId,
        key: SelectionKey,
        file: FileId,
    ) -> std::result::Result<PlaybackGrant, StoreFailure> {
        let (grant, publish) = self.read(|db| {
            let version = decision::Version::read(db, &self.writer)?;
            if let Some(stamp) = version
                && let Some(grant) = self.decision.lookup(stamp, scope, task, key, file)?
            {
                return Ok((grant, None));
            }
            let (grant, _, _, _) = Self::resolve_playback(&self.spans, db, scope, task, key, file)?;
            Ok((grant, version))
        })?;
        if let Some(stamp) = publish {
            self.decision.remember(stamp, scope, grant, &self.writer)?;
        }
        Ok(grant)
    }

    fn direct_files(
        &self,
        scope: Scope,
        grant: PlaybackGrant,
    ) -> std::result::Result<(Selection, Manifest, Vec<Payload>), StoreFailure> {
        self.read(|db| {
            let current = authorized(db, scope, grant.execution().task)?;
            direct::check(db, scope.history(), &current, grant)
        })
        .map_err(Into::into)
    }

    fn finish_recheck(
        &self,
        scope: Scope,
        grant: PlaybackGrant,
        plan: CommitPlan,
    ) -> std::result::Result<(), StoreFailure> {
        self.writer
            .transact(move |db| {
                let current = authorized(db, scope, grant.execution().task)?;
                direct::check(db, scope.history(), &current, grant)?;
                crate::commit::finish_recheck(db, &current, &plan)
            })
            .map_err(Into::into)
    }

    fn invalidate_completion(
        &self,
        scope: Scope,
        grant: PlaybackGrant,
        plan: CommitPlan,
    ) -> std::result::Result<(), StoreFailure> {
        self.writer
            .submit_checked(
                false,
                move |db| {
                    let current = authorized(db, scope, grant.execution().task)?;
                    direct::check(db, scope.history(), &current, grant)?;
                    crate::commit::invalidation::record(db, &current, grant.file, &plan)
                },
                Some(crate::commit::invalidation::CHECK),
            )
            .map(|_| ())
            .map_err(Into::into)
    }
}

impl SqliteStore {
    /// Check an authorized file choice before requesting a session. A pending
    /// choice can establish demand but grants no access. On a stale snapshot
    /// reread the caller's task before queuing anything.
    pub fn playback_member(&self, scope: Scope, task: &Task, file: FileId) -> Result<bool> {
        self.read(|db| {
            let owner = task.execution();
            if authorized(db, scope, owner.task)? != *task {
                return Err(StoreError::StalePlan);
            }
            let key = task.selection().ok_or(StoreError::StalePlan)?.key();
            // A successor can replace an inherited default with its own
            // version one. Only the default still uses the previous rows.
            let (layout, selected) = if task.inherited_selection() {
                crate::selection::default_source(db, owner.id)?
            } else {
                (owner.id, key.selection_version)
            };
            selection::includes(db, owner.id, layout, selected, key.manifest_id, file)
        })
    }

    // Exports also retain the immutable choice that supplied this file.
    // Its coordinates may differ from the owner of today's live claims.
    pub(crate) fn resolve_playback(
        spans: &Spans,
        db: &Connection,
        scope: Scope,
        task: TaskId,
        key: SelectionKey,
        file: FileId,
    ) -> Result<(PlaybackGrant, ExecutionId, SelectionVersion, Task)> {
        let current = authorized(db, scope, task)?;
        let owner = current.execution();
        let (source, layout, selected) = if current.creation() == Creation::Ready {
            direct::check_source(db, &current, key)?;
            let (_, layout, selected) = crate::selection::inherited_base(db, &current)?;
            (PlaybackSource::Direct(owner), layout, selected)
        } else {
            if current.recheck_requested()
                || current.desired() != Desired::Run
                || current.selection() != Some(SelectionStatus::Confirmed(key))
                || !matches!(current.creation(), Creation::Bound(..))
            {
                return Err(StoreError::StalePlan);
            }
            let binding = current
                .writers()
                .bindings()
                .next()
                .ok_or(StoreError::Corrupt)?;
            // A late pause can still land after the user has requested resume.
            // Run intent plus the last observation does not fence that call.
            // A restart keeps its replacement paused. This authorizes a
            // picker check only. Opening must prove this entire file on
            // that binding, and each read must re-establish possession.
            if current.writers().binding_paused(binding) != Some(current.rechecking())
                || control::pending(db, scope.history(), binding)?.is_some()
            {
                return Err(StoreError::StalePlan);
            }
            selection::check_writer(db, scope.history(), binding, key)?;
            (
                PlaybackSource::Writer(binding),
                owner.id,
                key.selection_version,
            )
        };
        if !selection::includes(db, owner.id, layout, selected, key.manifest_id, file)? {
            return Err(StoreError::Unauthorized);
        }
        let grant = PlaybackGrant {
            source,
            selection: key,
            file: spans.resolve(db, layout, key.manifest_id, file)?,
            control_version: current.control_version(),
        };
        if matches!(source, PlaybackSource::Direct(_)) {
            direct::check_coverage(db, scope.history(), &current, grant.file)?;
        }
        Ok((grant, layout, selected, current))
    }
}

fn authorized(db: &Connection, scope: Scope, task: TaskId) -> Result<Task> {
    authority::check(db, scope)?;
    if !authority::owns(db, scope, task)? {
        return Err(StoreError::Unauthorized);
    }
    let current = projection::task(db, task)?.ok_or(StoreError::Corrupt)?;
    if !recovery::can_dispatch(db)? || current.is_frozen() {
        return Err(StoreError::RecoveryRequired);
    }
    if current.is_released() || current.desired() == Desired::Removed {
        return Err(StoreError::StalePlan);
    }
    if projection::claim(db, current.download().output)? != Claim::held_by(&current) {
        return Err(StoreError::Corrupt);
    }
    Ok(current)
}
