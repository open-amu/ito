//! Preserve the initial batch for add replay. A tracker edit shadows
//! that batch alone. Independent metadata credentials stay immutable.

mod metadata;
pub(crate) mod metainfo;
mod read;
mod trackers;

use crate::{Result, SqliteStore, StoreError, authority};
use ito_domain::{Task, TaskId};
use ito_ports::{
    acceptance::{Admission, Receipt, Request, Scope},
    files::{FileIdentity, Manifest, Target},
    sources::{ContentId, MetainfoBytes, SealedSources, SourceBinding, SourceKind, SourceStore},
    store::{CommitPlan, ProfileId, StoreFailure},
};
use rusqlite::{Connection, params};
use std::sync::Arc;

pub(crate) use metadata::check_layout;
pub(crate) use read::{check_mode, check_replay, validate};
pub(crate) use trackers::{edit_trackers, tracker_batch, validate_edits};

#[derive(Clone, Copy)]
enum Batch {
    Initial,
    Metadata,
}

pub(crate) enum SourceMode {
    Plain,
    Sourced,
}

fn encode(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Tracker => "tracker",
        SourceKind::WebSeed => "web_seed",
        SourceKind::HttpSeed => "http_seed",
        SourceKind::ExplicitPeer => "explicit_peer",
    }
}

pub(crate) fn insert(
    db: &Connection,
    profile: ProfileId,
    task: &Task,
    sources: &SealedSources,
) -> Result<()> {
    let owner = task.execution();
    let binding = SourceBinding {
        profile,
        task: owner.task,
        source: task.download().source,
    };
    if sources.binding() != binding {
        return Err(StoreError::InvalidPlan);
    }
    insert_entries(db, Batch::Initial, sources)?;
    let inserted = db.execute(
        "INSERT INTO network_source_sets(task_id,profile_id,source_id,initial_execution,entry_count,tag)
         VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            owner.task.get(),
            binding.profile.get(),
            binding.source.get(),
            owner.id.get(),
            sources.entries().len(),
            sources.tag()
        ],
    )?;
    if inserted != 1 {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

fn insert_entries(db: &Connection, batch: Batch, sources: &SealedSources) -> Result<()> {
    let mut insert = db.prepare_cached(match batch {
        Batch::Initial => {
            "INSERT INTO network_sources(task_id,ordinal,kind,tier,ciphertext)
         VALUES(?1,?2,?3,?4,?5)"
        }
        Batch::Metadata => {
            "INSERT INTO metadata_sources(task_id,ordinal,kind,tier,ciphertext)
         VALUES(?1,?2,?3,?4,?5)"
        }
    })?;
    for (ordinal, entry) in (1_u16..).zip(sources.entries()) {
        if insert.execute(params![
            sources.binding().task.get(),
            ordinal,
            encode(entry.kind()),
            entry.tier(),
            entry.ciphertext()
        ])? != 1
        {
            return Err(StoreError::Corrupt);
        }
    }
    Ok(())
}

/// The release transaction has already retired the task. A suppressed
/// write must roll back the claim, event and every other cleared envelope.
pub(crate) fn retire(db: &Connection, task: TaskId) -> Result<()> {
    db.execute(
        "UPDATE network_sources SET ciphertext=NULL WHERE task_id=?1 AND ciphertext IS NOT NULL",
        [task.get()],
    )?;
    read::verify_retirement(db, task, Batch::Initial)?;
    db.execute(
        "UPDATE metadata_sources SET ciphertext=NULL WHERE task_id=?1 AND ciphertext IS NOT NULL",
        [task.get()],
    )?;
    read::verify_retirement(db, task, Batch::Metadata)?;
    trackers::retire(db, task)
}

impl SourceStore for SqliteStore {
    fn prepare_sourced_files(
        &self,
        request: Request,
        root: FileIdentity,
        targets: Vec<Target>,
        content_id: Option<ContentId>,
    ) -> std::result::Result<Admission, StoreFailure> {
        self.prepare_managed_create(request, root, targets, SourceMode::Sourced, content_id)
    }

    fn commit_sourced_files(
        &self,
        request: Request,
        plan: CommitPlan,
        manifest: Manifest,
        sources: SealedSources,
        metainfo: Option<MetainfoBytes>,
    ) -> std::result::Result<Receipt, StoreFailure> {
        self.commit_managed_create(request, plan, manifest, Some(sources), metainfo)
    }

    fn prepare_trackers(
        &self,
        request: Request,
        batch: Option<Arc<SealedSources>>,
    ) -> std::result::Result<Admission, StoreFailure> {
        self.read(|db| {
            crate::commit::prepare_trackers(db, self.clock.as_ref(), request, batch.as_deref())
        })
        .map_err(Into::into)
    }

    fn commit_trackers(
        &self,
        request: Request,
        plan: CommitPlan,
        batch: Option<Arc<SealedSources>>,
    ) -> std::result::Result<Receipt, StoreFailure> {
        let clock = Arc::clone(&self.clock);
        self.writer
            .transact(move |db| {
                crate::commit::accept_trackers(db, clock.as_ref(), request, &plan, batch.as_deref())
            })
            .map_err(Into::into)
    }

    fn verify_source_replay(
        &self,
        scope: Scope,
        binding: SourceBinding,
        tag: &[u8; 32],
        roles: &[(SourceKind, u16)],
    ) -> std::result::Result<(), StoreFailure> {
        self.read(|db| {
            authority::check(db, scope)?;
            if binding.profile != scope.profile || !authority::owns(db, scope, binding.task)? {
                return Err(StoreError::Unauthorized);
            }
            read::verify(db, Batch::Initial, binding, tag, roles.iter().copied())
        })
        .map_err(Into::into)
    }

    fn load_sources(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> std::result::Result<Option<SealedSources>, StoreFailure> {
        self.read(|db| {
            authority::check(db, scope)?;
            if !authority::owns(db, scope, task)? {
                return Ok(None);
            }
            trackers::load(db, task)
        })
        .map_err(Into::into)
    }
}
