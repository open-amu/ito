//! Keep receipt fingerprints even after release. Only a live, complete
//! set of physical claims can authorize dispatch, reading or transfer.

mod manifest;
mod replay;

use ito_domain::{ExecutionId, TaskId};
use ito_ports::{
    acceptance::{Admission, Command, Receipt, Request},
    files::{
        DrainLease, FileIdentity, FileRoot, FileStore, MAX_TARGETS, Manifest, Target, WriteLease,
    },
    sources::{ContentId, MetainfoBytes, SealedSources},
    store::{CommitPlan, History, StoreFailure},
};
use rusqlite::{Connection, OptionalExtension};

use crate::{
    SqliteStore, StoreError, authority, commit, projection,
    sources::{SourceMode, metainfo},
};
pub(crate) use manifest::{check_count, check_held, insert, load};
pub(crate) use replay::check_replay;

pub(crate) fn managed(db: &Connection, execution: ExecutionId) -> crate::Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM file_manifests WHERE execution_id=?1)",
        [execution.get()],
        |r| r.get(0),
    )?)
}

impl SqliteStore {
    pub(crate) fn prepare_managed_create(
        &self,
        request: Request,
        root: FileIdentity,
        targets: Vec<Target>,
        mode: SourceMode,
        content_id: Option<ContentId>,
    ) -> Result<Admission, StoreFailure> {
        if !matches!(request.command, Command::Create(_)) {
            return Err(StoreFailure::InvalidPlan);
        }
        if targets.is_empty() || targets.len() > MAX_TARGETS {
            return Err(StoreFailure::OutOfRange);
        }
        for target in &targets {
            target.check()?;
        }
        let clock = self.clock.clone();
        self.writer
            .transact(move |db| {
                commit::prepare_create(
                    db,
                    clock.as_ref(),
                    request,
                    Some(root),
                    &targets,
                    mode,
                    content_id,
                )
            })
            .map_err(Into::into)
    }

    pub(crate) fn commit_managed_create(
        &self,
        request: Request,
        plan: CommitPlan,
        manifest: Manifest,
        sources: Option<SealedSources>,
        metainfo: Option<MetainfoBytes>,
    ) -> Result<Receipt, StoreFailure> {
        if !matches!(request.command, Command::Create(_)) {
            return Err(StoreFailure::InvalidPlan);
        }
        manifest.check()?;
        let record = metainfo.map(metainfo::Record::new);
        let clock = self.clock.clone();
        self.writer
            .transact(move |db| {
                let files = commit::ManagedFiles {
                    payloads: None,
                    manifest: &manifest,
                    sources: sources.as_ref(),
                    metainfo: record.as_ref(),
                };
                commit::accept_with_files(db, clock.as_ref(), request, &plan, Some(files))
            })
            .map_err(Into::into)
    }
}

impl FileStore for SqliteStore {
    fn prepare_files(
        &self,
        request: Request,
        root: FileIdentity,
        targets: Vec<Target>,
        content_id: Option<ContentId>,
    ) -> Result<Admission, StoreFailure> {
        self.prepare_managed_create(request, root, targets, SourceMode::Plain, content_id)
    }

    fn commit_files(
        &self,
        request: Request,
        plan: CommitPlan,
        manifest: Manifest,
        metainfo: Option<MetainfoBytes>,
    ) -> Result<Receipt, StoreFailure> {
        self.commit_managed_create(request, plan, manifest, None, metainfo)
    }

    fn target_count(&self, history: History, task: TaskId) -> Result<usize, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            db.query_row(
                "SELECT file_count FROM file_manifests JOIN executions USING(execution_id)
                WHERE task_id=?1 AND active=1",
                [task.get()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(StoreError::InvalidPlan)
        })
        .map_err(Into::into)
    }

    fn manifest(&self, history: History, task: TaskId) -> Result<Manifest, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            let current = projection::task(db, task)?.ok_or(StoreError::InvalidPlan)?;
            let execution = current.execution().id;
            if current.is_released() {
                return Err(StoreError::StalePlan);
            }
            let manifest = manifest::load(db, execution)?.ok_or(StoreError::InvalidPlan)?;
            manifest::check_count(db, execution, manifest.artifacts.len())?;
            Ok(manifest)
        })
        .map_err(Into::into)
    }

    fn dispatch_files<F: FileRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        lease: &WriteLease<F>,
        content_id: Option<ContentId>,
    ) -> Result<(), StoreFailure> {
        self.check_process_registration(plan.next().execution().session)?;
        let (profile, manifest) = lease.verified();
        if profile != history.profile {
            return Err(StoreFailure::Unauthorized);
        }
        let manifest = manifest.clone();
        self.writer
            .transact(move |db| {
                authority::check_history(db, history)?;
                commit::dispatch_files(db, &plan, &manifest, content_id)
            })
            .map_err(Into::into)
    }

    fn release_files<F: FileRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        lease: &DrainLease<F>,
    ) -> Result<bool, StoreFailure> {
        let (profile, manifest) = lease.verified();
        if profile != history.profile {
            return Err(StoreFailure::Unauthorized);
        }
        let manifest = manifest.clone();
        self.writer
            .submit(true, move |db| {
                authority::check_history(db, history)?;
                commit::release_with_files(db, &plan, Some(&manifest))
            })
            .map_err(Into::into)
    }
}
