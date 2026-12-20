//! A smaller delivery number alone proves nothing. Only the retained attempt
//! and its actual non-execution proof authorize a historical conflict.

use ito_domain::{Attempt, Binding, BindingId, CreateAttempt, CreateOutcome, Task};
use rusqlite::{Connection, OptionalExtension};

use super::{decode, evidence, number};
use crate::{Result, StoreError};

pub(super) fn record(db: &Connection, binding: Binding, sequence: i64) -> Result<()> {
    let execution = number(binding.attempt.execution.id.get())?;
    let attempt = number(binding.attempt.number.get())?;
    let proof: i64 = db
        .query_row(
            "SELECT e.evidence_id FROM attempts a
         JOIN outbox o USING(execution_id, effect_id)
         JOIN evidence e USING(execution_id, attempt)
         WHERE a.execution_id=?1 AND a.attempt=?2 AND a.was_uncertain=1
           AND o.kind='create' AND o.last_attempt > a.attempt
           AND e.kind='not_applied' AND e.source='projection'",
            [execution, attempt],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(StoreError::InvalidPlan)?;
    let observation = evidence::insert(
        db,
        binding.attempt,
        CreateOutcome::Bound(binding.id),
        sequence,
    )?;
    let inserted = db.execute(
        "INSERT INTO quarantines (execution_id, attempt, recorded_id, observed_id)
         VALUES (?1, ?2, ?3, ?4) ON CONFLICT (execution_id, attempt) DO NOTHING",
        [execution, attempt, proof, observation],
    )?;
    if inserted == 0
        && !db
            .prepare_cached(
                "SELECT 1 FROM quarantines WHERE execution_id=?1 AND attempt=?2 AND recorded_id=?3",
            )?
            .exists([execution, attempt, proof])?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(super) fn restore(db: &Connection, mut task: Task, latest: CreateAttempt) -> Result<Task> {
    let mut query = db.prepare_cached(
        "SELECT q.attempt, e.binding_id FROM quarantines q
         JOIN evidence first ON first.evidence_id=q.recorded_id
         JOIN evidence e ON e.execution_id=q.execution_id AND e.attempt=q.attempt
         WHERE q.execution_id=?1 AND q.attempt < ?2 AND first.kind='not_applied'
           AND e.kind='bound' AND e.source='projection' ORDER BY e.binding_id",
    )?;
    let mut rows = query.query([
        number(latest.execution.id.get())?,
        number(latest.number.get())?,
    ])?;
    while let Some(row) = rows.next()? {
        let binding = Binding {
            attempt: CreateAttempt {
                number: decode(row.get(0)?, Attempt::new)?,
                ..latest
            },
            id: decode(row.get(1)?, BindingId::new)?,
        };
        task = task
            .historical_writer(binding)
            .map_err(|_| StoreError::Corrupt)?
            .ok_or(StoreError::Corrupt)?;
    }
    Ok(task)
}
