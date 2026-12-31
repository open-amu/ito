//! Restoring a backup preserves the principal's key even as old grants expire.

use super::{ManagedFiles, accept_with_files, receipt};
use crate::{
    Result, SqliteStore, StoreError, authority,
    checkpoint::sharing,
    files, selection,
    sources::{self, SourceMode, metainfo},
};
use ito_domain::{RequestId, SourceId, Start};
use ito_ports::{
    acceptance::{Receipt, Request, Scope, WindowId},
    files::{AddStore, FileIdentity, InitialSelection, PayloadLease, PayloadRoot, Target},
    sources::{SealedSources, SourceBinding},
    store::{CommitPlan, StoreEpoch, StoreFailure, Write},
};
use rusqlite::{Connection, params};

type Outcome<T> = std::result::Result<T, StoreFailure>;

pub(super) fn contains(db: &Connection, receipt: Receipt) -> Result<bool> {
    Ok(db
        .prepare_cached("SELECT 1 FROM host_tasks WHERE operation_id=?1")?
        .exists([receipt.operation.get()])?)
}

pub(super) fn insert(
    db: &Connection,
    request: Request,
    initial: &InitialSelection,
    receipt: Receipt,
) -> Result<()> {
    let key = initial.host_task_id.to_bytes();
    let principal = request.scope.principal;
    if db
        .prepare_cached("SELECT 1 FROM host_tasks WHERE principal_id=?1 AND host_task_id=?2")?
        .exists(params![principal.get(), key])?
    {
        return Err(StoreError::RequestConflict);
    }
    let paused = initial.start == Start::Paused;
    let digest = selection::host_digest(receipt, principal, initial);
    if db.execute(
        "INSERT INTO host_tasks(task_id,operation_id,principal_id,host_task_id,paused,all_files,digest)
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![receipt.task.get(), receipt.operation.get(), principal.get(), key, paused, initial.all_files, digest]
    )? != 1 {
        return Err(StoreError::Corrupt);
    }
    if initial.sharing != Default::default() {
        sharing::save_intent(db, principal, receipt, initial.sharing)?;
    }
    Ok(())
}

fn original(
    db: &Connection,
    scope: Scope,
    initial: &InitialSelection,
    envelope: [u8; 32],
) -> Result<Option<(Receipt, SourceBinding)>> {
    authority::check(db, scope)?;
    let key = initial.host_task_id.to_bytes();
    let mut stmt = db.prepare_cached(
        "SELECT h.task_id,h.operation_id,h.paused,h.all_files,h.digest,r.request_id,r.store_epoch,t.source_id,m.digest AS envelope_digest
         FROM host_tasks h LEFT JOIN receipts r USING(operation_id,task_id,principal_id)
         LEFT JOIN tasks t USING(task_id) LEFT JOIN task_metainfo m USING(task_id) WHERE h.principal_id=?1 AND h.host_task_id=?2")?;
    let mut rows = stmt.query(params![scope.principal.get(), key])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let paused = crate::columns::flag(row.get(2)?)?;
    let all_files = crate::columns::flag(row.get(3)?)?;
    let digest: [u8; 32] = crate::columns::fixed(row, "digest")?;
    let request = RequestId::new(row.get(5)?).ok_or(StoreError::Corrupt)?;
    let epoch = StoreEpoch::new(row.get(6)?).ok_or(StoreError::Corrupt)?;
    let source = SourceId::new(row.get(7)?).ok_or(StoreError::Corrupt)?;
    // Scope was checked against today's authorization. Decode only the
    // receipt of this key in its original history, never an old grant.
    let receipt =
        receipt::lookup(db, Scope { epoch, ..scope }, request, None)?.ok_or(StoreError::Corrupt)?;
    if receipt.task.get() != row.get::<_, u64>(0)?
        || receipt.operation.get() != row.get::<_, u64>(1)?
        || !authority::owns(db, scope, receipt.task)?
    {
        return Err(StoreError::Corrupt);
    }
    if paused != (initial.start == Start::Paused)
        || all_files != initial.all_files
        || sharing::intent(db, receipt.task, receipt.control_version)?.unwrap_or_default()
            != initial.sharing
        || crate::columns::fixed::<32>(row, "envelope_digest")? != envelope
    {
        return Err(StoreError::RequestConflict);
    }
    metainfo::check_replay(db, receipt.task, Some(initial.metainfo.content_id()))?;
    selection::check_replay(db, receipt, &initial.input)?;
    if digest != selection::host_digest(receipt, scope.principal, initial) {
        return Err(StoreError::Corrupt);
    }
    Ok(Some((
        receipt,
        SourceBinding {
            profile: scope.profile,
            task: receipt.task,
            source,
        },
    )))
}

pub(super) fn replay(
    db: &Connection,
    request: Request,
    initial: &InitialSelection,
    receipt: Receipt,
    record: &metainfo::Record,
) -> Result<()> {
    match original(db, request.scope, initial, record.digest())? {
        Some((found, _)) if found == receipt => Ok(()),
        _ => Err(StoreError::RequestConflict),
    }
}

impl AddStore for SqliteStore {
    fn added(
        &self,
        scope: Scope,
        root: FileIdentity,
        targets: &[Target],
        initial: &InitialSelection,
        sourced: bool,
    ) -> Outcome<Option<(Receipt, SourceBinding)>> {
        initial.check()?;
        // Include the canonical outer encoding, which can change every
        // original display name without changing either info-hash.
        let digest = metainfo::Record::digest_of(&initial.metainfo);
        self.read(|db| {
            let result = original(db, scope, initial, digest)?;
            if let Some((receipt, _)) = result {
                files::check_replay(db, receipt.task, Some(root), targets.iter())?;
                sources::check_mode(
                    db,
                    receipt.task,
                    if sourced {
                        SourceMode::Sourced
                    } else {
                        SourceMode::Plain
                    },
                )?;
            }
            Ok(result)
        })
        .map_err(Into::into)
    }

    fn add_window(&self, scope: Scope, previous: Option<WindowId>) -> Outcome<WindowId> {
        self.window(scope, WindowId::LOCAL_TTL, authority::Window::Add(previous))
            .map_err(Into::into)
    }

    fn commit_add<F: PayloadRoot>(
        &self,
        request: Request,
        plan: CommitPlan,
        sources: Option<SealedSources>,
        lease: &PayloadLease<F>,
    ) -> Outcome<Receipt> {
        let Write::Create(_, Some(initial)) = plan.write() else {
            return Err(StoreFailure::InvalidPlan);
        };
        let (profile, base, payloads) = lease.verified();
        if profile != request.scope.profile {
            return Err(StoreFailure::Unauthorized);
        }
        let record = metainfo::Record::new(initial.metainfo.clone());
        let manifest = base.clone();
        let payloads = payloads.to_vec();
        let clock = self.clock.clone();
        self.writer
            .transact(move |db| {
                let files = ManagedFiles {
                    manifest: &manifest,
                    sources: sources.as_ref(),
                    metainfo: Some(&record),
                    payloads: Some(&payloads),
                };
                accept_with_files(db, clock.as_ref(), request, &plan, Some(files))
            })
            .map_err(Into::into)
    }
}
