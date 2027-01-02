//! Only the transaction that still observes the same live grant and
//! prepared copy may authorize publication. Confirmation grants no I/O.

mod record;

use crate::{Result, SqliteStore, StoreError, authority, playback::Spans, recovery, selection};
use ito_domain::{ExecutionId, SelectionVersion, TaskId};
use ito_ports::{
    acceptance::Scope,
    export::{ExportPlan, ExportRecord, ExportSource, ExportStore, MAX_EXPORTS_PER_TASK},
    playback::PlaybackGrant,
    store::StoreFailure,
};
use rusqlite::{Connection, params};

impl ExportStore for SqliteStore {
    fn export_source(
        &self,
        scope: Scope,
        grant: PlaybackGrant,
    ) -> std::result::Result<ExportSource, StoreFailure> {
        self.read(|db| Ok(source(db, &self.spans, scope, grant)?.0))
            .map_err(Into::into)
    }

    fn export_record(
        &self,
        scope: Scope,
        task: TaskId,
        destination: [u8; 32],
    ) -> std::result::Result<Option<ExportRecord>, StoreFailure> {
        self.read(|db| {
            authorize(db, scope, task)?;
            let entry = record::load(db, scope.profile, task, destination)?;
            check_count(db, task, entry.is_none())?;
            Ok(entry.map(|(record, _)| record))
        })
        .map_err(Into::into)
    }

    fn commit_export(
        &self,
        scope: Scope,
        plan: ExportPlan,
    ) -> std::result::Result<(), StoreFailure> {
        self.writer
            .transact(move |db| commit(db, scope, &plan))
            .map_err(Into::into)
    }
}

fn authorize(db: &Connection, scope: Scope, task: TaskId) -> Result<()> {
    authority::check(db, scope)?;
    if !authority::owns(db, scope, task)? {
        return Err(StoreError::Unauthorized);
    }
    if !recovery::can_dispatch(db)? {
        return Err(StoreError::RecoveryRequired);
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Origin {
    execution: ExecutionId,
    version: SelectionVersion,
}

fn source(
    db: &Connection,
    spans: &Spans,
    scope: Scope,
    grant: PlaybackGrant,
) -> Result<(ExportSource, Origin)> {
    let owner = grant.execution();
    let file = grant.file.file_id();
    let (current, execution, version, task) =
        SqliteStore::resolve_playback(spans, db, scope, owner.task, grant.selection, file)?;
    // Early playback never authorizes a copy from a paused scan or
    // the partial predecessor of a queued download.
    if current != grant
        || task.recheck_requested()
        || (task.rechecking() && task.direct_playback().is_none())
    {
        return Err(StoreError::StalePlan);
    }
    let payload = selection::existing(db, owner.id, &[file])?
        .pop()
        .ok_or(StoreError::Corrupt)?;
    let saved = payload.saved.ok_or(StoreError::StalePlan)?;
    let source = ExportSource {
        task: owner.task,
        file,
        control_version: grant.control_version,
        identity: saved.identity,
        length: grant.file.length(),
    };
    Ok((source, Origin { execution, version }))
}

// Compare the independent lifetime count even on a miss. A missing row
// after an uncertain result must never silently reopen the destination.
fn check_count(db: &Connection, task: TaskId, new: bool) -> Result<()> {
    let (actual, accepted) = db
        .prepare_cached(
            "SELECT (SELECT count(*) FROM exports WHERE task_id=?1),
                (SELECT accepted FROM export_counts WHERE task_id=?1)",
        )?
        .query_row([task.get()], |row| {
            Ok((row.get::<_, usize>(0)?, row.get::<_, Option<usize>>(1)?))
        })?;
    if actual > MAX_EXPORTS_PER_TASK || accepted != (actual != 0).then_some(actual) {
        return Err(StoreError::Corrupt);
    }
    if new && actual == MAX_EXPORTS_PER_TASK {
        return Err(StoreError::QuotaExceeded);
    }
    Ok(())
}

pub(crate) fn commit(db: &Connection, scope: Scope, plan: &ExportPlan) -> Result<()> {
    let next = plan.next();
    let task = next.source.task;
    // Neither a cached playback decision nor a span outside this
    // transaction can supply a grant for a new physical action.
    let live = match plan.write().grant() {
        Some(grant) => Some(source(db, &Spans::default(), scope, grant)?),
        None => {
            authorize(db, scope, task)?;
            None
        }
    };
    let current = record::load(db, scope.profile, task, next.destination)?;
    if !plan.matches(
        scope.history(),
        current.as_ref().map(|(record, _)| record),
        live.as_ref().map(|(source, _)| source),
    ) {
        return Err(StoreError::StalePlan);
    }
    check_count(db, task, current.is_none())?;
    match current {
        None => {
            if db
                .prepare_cached("SELECT 1 FROM exports WHERE token=?1")?
                .exists(params![next.proof.token.get().to_be_bytes()])?
            {
                return Err(StoreError::RequestConflict);
            }
            let (_, origin) = live.ok_or(StoreError::InvalidPlan)?;
            record::insert(db, next, origin)?;
            check_count(db, task, false)?;
        }
        Some((_, origin)) => record::advance(db, next, origin)?,
    }
    if record::load(db, scope.profile, task, next.destination)?
        .as_ref()
        .map(|(r, _)| r)
        != Some(next)
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(crate) fn validate(db: &Connection) -> Result<()> {
    let mut counts = db.prepare("SELECT task_id FROM export_counts")?;
    let mut rows = counts.query([])?;
    while let Some(row) = rows.next()? {
        check_count(
            db,
            TaskId::new(row.get(0)?).ok_or(StoreError::Corrupt)?,
            false,
        )?;
    }
    record::validate(db)
}
