//! A smaller delivery number alone proves nothing. Only the retained attempt
//! and its actual non-execution proof authorize a historical conflict.

use ito_domain::{Attempt, Binding, BindingId, CreateAttempt, CreateOutcome, Task};
use rusqlite::{Connection, OptionalExtension};

use super::{decode, evidence, number};
use crate::{Result, StoreError};

// A gap or a stop delivery leaves the observation uncorrelated. Once a
// create is known to have a successor, its absence proof is mandatory.
fn retirement_proof(db: &Connection, execution: i64, attempt: i64) -> Result<i64> {
    let delivery = db
        .query_row(
            "SELECT o.kind='create',
                    CASE WHEN a.was_uncertain=1 AND o.last_attempt>a.attempt THEN e.evidence_id END
             FROM attempts a
             LEFT JOIN outbox o USING (execution_id, effect_id)
             LEFT JOIN evidence e ON e.execution_id=a.execution_id AND e.attempt=a.attempt
                 AND e.kind='not_applied' AND e.source='projection'
             WHERE a.execution_id=?1 AND a.attempt=?2",
            [execution, attempt],
            |row| Ok((row.get::<_, bool>(0)?, row.get::<_, Option<i64>>(1)?)),
        )
        .optional()?;
    match delivery {
        None | Some((false, _)) => Err(StoreError::UnmatchedEvidence),
        Some((true, proof)) => proof.ok_or(StoreError::Corrupt),
    }
}

pub(super) fn record(db: &Connection, binding: Binding, sequence: i64) -> Result<()> {
    let execution = number(binding.attempt.execution.id.get())?;
    let attempt = number(binding.attempt.number.get())?;
    let proof = retirement_proof(db, execution, attempt)?;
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

pub(super) fn rebuild(db: &Connection, mut task: Task, latest: CreateAttempt) -> Result<Task> {
    let mut query = db.prepare_cached(
        "SELECT q.attempt, e.binding_id,
                a.was_uncertain=1 AND o.kind='create' AND o.last_attempt=?2
                AND first.kind='not_applied' AND first.source='projection'
         FROM quarantines q
         LEFT JOIN attempts a USING (execution_id, attempt)
         LEFT JOIN outbox o USING (execution_id, effect_id)
         LEFT JOIN evidence first ON first.evidence_id=q.recorded_id
             AND first.execution_id=q.execution_id AND first.attempt=q.attempt
         LEFT JOIN evidence e ON e.execution_id=q.execution_id AND e.attempt=q.attempt
             AND e.kind='bound' AND e.source='projection'
         WHERE q.execution_id=?1 AND q.attempt < ?2 ORDER BY e.binding_id",
    )?;
    let mut rows = query.query([
        number(latest.execution.id.get())?,
        number(latest.number.get())?,
    ])?;
    while let Some(row) = rows.next()? {
        // Filtering invalid proofs in SQL would silently drop the writer.
        // Check the same retirement facts as record, including the original
        // uncertainty, without one extra query per historical binding.
        if row.get::<_, Option<bool>>(2)? != Some(true) {
            return Err(StoreError::Corrupt);
        }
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
