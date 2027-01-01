//! Rank is a projection of relative moves. A handoff replaces the writer,
//! never the task, and only release removes its place.

use crate::{Result, StoreError, authority};
use ito_domain::TaskId;
use ito_ports::acceptance::{QueueMove, Scope};
use rusqlite::{Connection, OptionalExtension};

pub(crate) fn validate(db: &Connection) -> Result<()> {
    if db
        .prepare(
            "SELECT 1 FROM tasks t LEFT JOIN task_queue q USING(task_id)
          WHERE (t.released=0)!=(q.task_id IS NOT NULL) OR q.moving!=0 OR q.place<=0",
        )?
        .exists([])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

fn visible(db: &Connection, scope: Scope, task: TaskId) -> Result<i64> {
    if !authority::owns(db, scope, task)? {
        return Err(StoreError::Unauthorized);
    }
    db.prepare_cached(
        "SELECT q.place FROM task_queue q JOIN tasks t USING(task_id)
         WHERE task_id=?1 AND moving=0 AND t.desired!='removed' AND t.released=0",
    )?
    .query_row([task.get()], |r| r.get(0))
    .optional()?
    .ok_or(StoreError::InvalidPlan)
}

pub(crate) struct Interval {
    task: TaskId,
    from: i64,
    to: i64,
}

// Resolve relative operands anew inside acceptance. Never reuse a
// destination from an earlier scan or infer it from a task number.
pub(crate) fn change(
    db: &Connection,
    scope: Scope,
    task: TaskId,
    movement: QueueMove,
) -> Result<Option<Interval>> {
    authority::check(db, scope)?;
    let from = visible(db, scope, task)?;
    let to = match movement {
        QueueMove::Front => db.query_row(
            "SELECT min(place) FROM task_queue WHERE moving=0",
            [],
            |r| r.get(0),
        )?,
        QueueMove::Back => db.query_row(
            "SELECT max(place) FROM task_queue WHERE moving=0",
            [],
            |r| r.get(0),
        )?,
        QueueMove::Before(anchor) => {
            if task == anchor {
                return Err(StoreError::InvalidPlan);
            }
            let target = visible(db, scope, anchor)?;
            if from < target {
                db.query_row(
                    "SELECT max(place) FROM task_queue WHERE moving=0 AND place<?1",
                    [target],
                    |r| r.get(0),
                )?
            } else {
                target
            }
        }
    };
    Ok((from != to).then_some(Interval { task, from, to }))
}

impl Interval {
    // The moving partition keeps UNIQUE active even when SQLite updates
    // adjacent rows out of order. Both statements share the write transaction.
    // Shift towards the vacated place, so no value can leave the interval.
    pub(crate) fn apply(self, db: &Connection) -> Result<()> {
        let low = self.from.min(self.to);
        let high = self.from.max(self.to);
        let step = if self.from < self.to { -1 } else { 1 };
        let shifted = db.execute(
            "UPDATE task_queue SET moving=1,place=CASE WHEN task_id=?1 THEN ?2 ELSE place+?3 END
             WHERE moving=0 AND place BETWEEN ?4 AND ?5",
            rusqlite::params![self.task.get(), self.to, step, low, high],
        )?;
        if shifted < 2
            || shifted
                != db.execute(
                    "UPDATE task_queue SET moving=0 WHERE moving=1 AND place BETWEEN ?1 AND ?2",
                    [low, high],
                )?
        {
            return Err(StoreError::Corrupt);
        }
        Ok(())
    }
}

impl crate::SqliteStore {
    /// Read one ordinary candidate and the queue watermark in the same
    /// snapshot. Reread after Busy, StalePlan or a change in either field.
    pub fn queue_rank(
        &self,
        history: ito_ports::store::History,
        task: TaskId,
    ) -> std::result::Result<ito_ports::delivery::QueueRank, ito_ports::store::StoreFailure> {
        self.read(|db| {
            authority::check_history(db,history)?;
            let mut query = db.prepare_cached(
                "SELECT place,(SELECT max(operation_id) FROM task_edits WHERE kind='queue') AS latest
                 FROM task_queue WHERE task_id=?1 AND moving=0"
            )?;
            let mut rows = query.query([task.get()])?;
            let row=rows.next()?.ok_or(StoreError::StalePlan)?;
            let latest = row.get::<_,Option<u64>>("latest")?.map(|raw| {
                ito_ports::acceptance::OperationId::new(raw).ok_or(StoreError::Corrupt)
            }).transpose()?;
            Ok(ito_ports::delivery::QueueRank{place:row.get("place")?,latest})
        }).map_err(Into::into)
    }
}
