//! The review log is diagnostic only. An acknowledgement lost at commit
//! must match every field before the current observation can be published.

use super::*;
use ito_ports::{acceptance::Authorization, store::StoreEpoch};
use rusqlite::params;

pub(super) fn last(db: &Connection, mut scope: Scope, id: TaskId) -> Result<Option<ExitReview>> {
    let mut query = db.prepare_cached(
        "SELECT x.execution_id,x.task_id,x.generation,x.instance_id,x.instance_epoch,
        r.attempt,r.binding_id,r.issued_epoch,r.authorization,r.revision,r.holder_pid,
        r.time_base,r.holder_start,r.nonce,r.verified_at FROM exit_reviews r
        JOIN executions x USING(execution_id) WHERE x.task_id=?1 AND r.principal_id=?2
        ORDER BY x.generation DESC LIMIT 1",
    )?;
    let mut rows = query.query([id.get(), scope.principal.get()])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let execution = projection::execution(row)?;
    scope.epoch = StoreEpoch::new(row.get(7)?).ok_or(StoreError::Corrupt)?;
    scope.authorization = Authorization::new(row.get(8)?).ok_or(StoreError::Corrupt)?;
    let start = u64::from_be_bytes(row.get(12)?);
    let holder_start = match row.get::<_, String>(11)?.as_str() {
        "linux" => HolderStart::Linux(start),
        "darwin" => HolderStart::Darwin(start),
        "windows" => HolderStart::Windows(start),
        _ => return Err(StoreError::Corrupt),
    };
    Ok(Some(ExitReview {
        scope,
        execution,
        attempt: Attempt::new(row.get(5)?).ok_or(StoreError::Corrupt)?,
        binding: row
            .get::<_, Option<u64>>(6)?
            .map(|v| BindingId::new(v).ok_or(StoreError::Corrupt))
            .transpose()?,
        revision: Revision::new(row.get(9)?).ok_or(StoreError::Corrupt)?,
        holder_pid: row.get(10)?,
        holder_start,
        nonce: row.get(13)?,
        verified_at: Some(row.get(14)?),
    }))
}

pub(super) fn commit(db: &Connection, task: &Task, review: ExitReview) -> Result<bool> {
    let id = review.execution.task;
    if unsettled(db, review.scope, id)?.as_ref() != Some(task) {
        return Ok(false);
    }
    let (base, start) = match review.holder_start {
        HolderStart::Linux(start) => ("linux", start),
        HolderStart::Darwin(start) => ("darwin", start),
        HolderStart::Windows(start) => ("windows", start),
    };
    if db.execute(
        "INSERT INTO exit_reviews(execution_id,attempt,binding_id,issued_epoch,
        principal_id,authorization,revision,holder_pid,time_base,holder_start,nonce,verified_at)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
        ON CONFLICT(execution_id) DO NOTHING",
        params![
            review.execution.id.get(),
            review.attempt.get(),
            review.binding.map(BindingId::get),
            review.scope.epoch.get(),
            review.scope.principal.get(),
            review.scope.authorization.get(),
            review.revision.get(),
            review.holder_pid,
            base,
            start.to_be_bytes(),
            review.nonce,
            review.verified_at
        ],
    )? != 1
    {
        return Ok(false);
    }
    if unsettled(db, review.scope, id)?.as_ref() != Some(task)
        || last(db, review.scope, id)? != Some(review)
    {
        return Err(StoreError::Corrupt);
    }
    #[cfg(test)]
    crate::process_lock::cut("before-review");
    Ok(true)
}
