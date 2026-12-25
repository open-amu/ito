//! Every delivery needs a fresh, coherent decision about the caller, writer
//! and selected file. A prior decision requires the same committed snapshot.

mod decision;
mod spans;

use crate::{Result, SqliteStore, StoreError, authority, control, files, projection, recovery};
use ito_domain::{Binding, Creation, Desired, FileId, SelectionKey, SelectionStatus, TaskId};
use ito_ports::{
    acceptance::Scope,
    playback::{PlaybackGrant, PlaybackStore},
    store::{Claim, History, StoreFailure},
};
use rusqlite::{Connection, OptionalExtension, params};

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
            let grant = self.resolve_playback(db, scope, task, key, file)?;
            Ok((grant, version))
        })?;
        if let Some(stamp) = publish {
            self.decision.remember(stamp, scope, grant, &self.writer)?;
        }
        Ok(grant)
    }
}

impl SqliteStore {
    fn resolve_playback(
        &self,
        db: &Connection,
        scope: Scope,
        task: TaskId,
        key: SelectionKey,
        file: FileId,
    ) -> Result<PlaybackGrant> {
        authority::check(db, scope)?;
        if !authority::owns(db, scope, task)? {
            return Err(StoreError::Unauthorized);
        }
        let current = projection::task(db, task)?.ok_or(StoreError::Corrupt)?;
        if !recovery::can_dispatch(db)? || current.is_frozen() {
            return Err(StoreError::RecoveryRequired);
        }
        if current.is_released()
            || current.rechecking()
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
        if current.writers().binding_paused(binding) != Some(false)
            || control::pending(db, scope.history(), binding)?.is_some()
        {
            return Err(StoreError::StalePlan);
        }
        if projection::claim(db, current.download().output)? != Claim::held_by(&current) {
            return Err(StoreError::Corrupt);
        }
        check_selection(db, scope.history(), binding, key, file)?;
        Ok(PlaybackGrant {
            binding,
            selection: key,
            file: self
                .spans
                .resolve(db, current.execution().id, key.manifest_id, file)?,
            control_version: current.control_version(),
        })
    }
}

// Historical payload mappings outlive selection changes and release. Require
// the exact current readback and live physical claims even for a known span.
fn check_selection(
    db: &Connection,
    history: History,
    binding: Binding,
    key: SelectionKey,
    file: FileId,
) -> Result<()> {
    let execution = binding.attempt.execution.id;
    let base_count = db
        .prepare_cached(
            "SELECT f.file_count FROM content_layouts l
             JOIN bindings b USING(execution_id,binding_id)
             JOIN file_manifests f USING(execution_id)
             JOIN control_actions a USING(execution_id,binding_id,manifest_id)
             WHERE l.execution_id=?1 AND l.binding_id=?2 AND b.attempt=?3 AND b.active=1
               AND l.manifest_id=?4 AND a.selection_version=?5 AND a.issued_epoch=?6
               AND a.kind='select' AND a.state='applied'",
        )?
        .query_row(
            params![
                execution.get(),
                binding.id.get(),
                binding.attempt.number.get(),
                key.manifest_id.get(),
                key.selection_version.get(),
                history.epoch.get(),
            ],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(StoreError::Corrupt)?;
    files::check_count(db, execution, base_count)?;
    // A shared piece can span several payloads. Check every pin in this
    // bounded selection, without scanning files retained from old choices.
    let (complete, selected) = db
        .prepare_cached(
            "SELECT count(c.file_token)=s.member_count AND count(m.file_id)=s.member_count,
                    count(*) FILTER (WHERE m.file_id=?3)=1
             FROM selections s
             LEFT JOIN selection_members m USING(execution_id,selection_version)
             LEFT JOIN payloads p USING(execution_id,file_id)
             LEFT JOIN payload_claims c USING(execution_id,file_token)
             WHERE s.execution_id=?1 AND s.selection_version=?2 GROUP BY s.member_count",
        )?
        .query_row(
            params![
                execution.get(),
                key.selection_version.get(),
                file.get().to_be_bytes()
            ],
            |row| Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?)),
        )
        .optional()?
        .ok_or(StoreError::Corrupt)?;
    if !complete {
        return Err(StoreError::Corrupt);
    }
    if !selected {
        return Err(StoreError::Unauthorized);
    }
    Ok(())
}
