//! Initial sources belong to one task, independently of its current writer.
//! Only file acceptance can seal the set. Storage never handles plaintext.

mod read;

use crate::{Result, SqliteStore, StoreError, authority};
use ito_domain::{Task, TaskId};
use ito_ports::{
    acceptance::{Admission, Receipt, Request, Scope},
    files::{FileIdentity, Manifest, Target},
    sources::{SealedSources, SourceBinding, SourceKind, SourceStore},
    store::{CommitPlan, ProfileId, StoreFailure},
};
use rusqlite::{Connection, params};

pub(crate) use read::{check_mode, check_replay, validate};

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
    let mut insert = db.prepare_cached(
        "INSERT INTO network_sources(task_id,ordinal,kind,tier,ciphertext)
         VALUES(?1,?2,?3,?4,?5)",
    )?;
    for (ordinal, entry) in (1_u16..).zip(sources.entries()) {
        if insert.execute(params![
            owner.task.get(),
            ordinal,
            encode(entry.kind()),
            entry.tier(),
            entry.ciphertext()
        ])? != 1
        {
            return Err(StoreError::Corrupt);
        }
    }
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

/// The release transaction has already retired the task. A suppressed
/// write must roll back the claim, event and every other cleared envelope.
pub(crate) fn retire(db: &Connection, task: TaskId) -> Result<()> {
    db.execute(
        "UPDATE network_sources SET ciphertext=NULL WHERE task_id=?1 AND ciphertext IS NOT NULL",
        [task.get()],
    )?;
    read::verify_retirement(db, task)
}

impl SourceStore for SqliteStore {
    fn prepare_sourced_files(
        &self,
        request: Request,
        root: FileIdentity,
        targets: Vec<Target>,
    ) -> std::result::Result<Admission, StoreFailure> {
        self.prepare_managed_create(request, root, targets, SourceMode::Sourced)
    }

    fn commit_sourced_files(
        &self,
        request: Request,
        plan: CommitPlan,
        manifest: Manifest,
        sources: SealedSources,
    ) -> std::result::Result<Receipt, StoreFailure> {
        self.commit_managed_create(request, plan, manifest, Some(sources))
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
            read::verify(db, binding, tag, roles.iter().copied())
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
            read::load(db, task)
        })
        .map_err(Into::into)
    }
}
