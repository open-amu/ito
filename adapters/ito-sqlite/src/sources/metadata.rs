//! A metadata supplement has its own replay identity and no effect on
//! command history. The first layout, tag and ordered slots win together.

mod scope;

use super::{Batch, insert_entries, read};
use crate::{Result, SqliteStore, StoreError, authority, projection, selection};
use ito_domain::{ManifestId, TaskId};
use ito_ports::{
    acceptance::Scope,
    files::FileIdentity,
    sources::{
        MetadataAdmission, MetadataInput, MetadataPlan, MetadataStore, SealedMetadata, SourceKind,
    },
    store::StoreFailure,
};
use rusqlite::{Connection, params};

pub(crate) use scope::check_layout;
pub(super) use scope::validate;

fn commit(db: &Connection, plan: MetadataPlan) -> Result<()> {
    let guard = plan.write();
    let input = guard.input();
    let owner = input.owner(guard.scope().profile);
    let sealed = plan.next().sources();
    let manifest = input.manifest();
    match scope::prepare(db, guard.scope(), guard.root(), input)? {
        MetadataAdmission::Replay => {
            return read::verify(
                db,
                Batch::Metadata,
                owner,
                sealed.tag(),
                sealed.entries().iter().map(|e| (e.kind(), e.tier())),
            );
        }
        MetadataAdmission::Fresh(current) => {
            let claim = projection::claim(db, current.download().output)?;
            if !plan.matches(&current, claim) {
                return Err(StoreError::StalePlan);
            }
        }
    }
    insert_entries(db, Batch::Metadata, sealed)?;
    let inserted = db.execute(
        "INSERT INTO metadata_source_sets(task_id,profile_id,source_id,execution_id,binding_id,
            manifest_id,layout,entry_count,tag) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![
            owner.task.get(),
            owner.profile.get(),
            owner.source.get(),
            input.binding().attempt.execution.id.get(),
            input.binding().id.get(),
            manifest.manifest_id().get(),
            selection::encode_layout(manifest),
            sealed.entries().len(),
            sealed.tag()
        ],
    )?;
    if inserted != 1 || !read::has_metadata(db, owner.task)? {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

impl MetadataStore for SqliteStore {
    fn prepare_metadata(
        &self,
        scope: Scope,
        root: FileIdentity,
        input: &MetadataInput,
    ) -> std::result::Result<MetadataAdmission, StoreFailure> {
        self.read(|db| scope::prepare(db, scope, root, input))
            .map_err(Into::into)
    }

    fn verify_metadata_replay(
        &self,
        scope: Scope,
        root: FileIdentity,
        input: &MetadataInput,
        tag: &[u8; 32],
        roles: &[(SourceKind, u16)],
    ) -> std::result::Result<(), StoreFailure> {
        self.read(|db| {
            if !matches!(
                scope::prepare(db, scope, root, input)?,
                MetadataAdmission::Replay
            ) {
                return Err(StoreError::StalePlan);
            }
            read::verify(
                db,
                Batch::Metadata,
                input.owner(scope.profile),
                tag,
                roles.iter().copied(),
            )
        })
        .map_err(Into::into)
    }

    fn commit_metadata_sources(&self, plan: MetadataPlan) -> std::result::Result<(), StoreFailure> {
        self.writer
            .transact(move |db| commit(db, plan))
            .map_err(Into::into)
    }

    fn load_metadata_sources(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> std::result::Result<Option<SealedMetadata>, StoreFailure> {
        self.read(|db| {
            authority::check(db, scope)?;
            if !authority::owns(db, scope, task)? {
                return Ok(None);
            }
            let Some(sealed) = read::load(db, task, Batch::Metadata)? else {
                return Ok(None);
            };
            let id = db.query_row(
                "SELECT manifest_id FROM metadata_source_sets WHERE task_id=?1",
                [task.get()],
                |row| row.get(0),
            )?;
            let manifest = ManifestId::new(id).ok_or(StoreError::Corrupt)?;
            SealedMetadata::new(manifest, sealed)
                .map(Some)
                .ok_or(StoreError::Corrupt)
        })
        .map_err(Into::into)
    }
}
