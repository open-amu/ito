use ito_domain::{
    BindingId, CreateAttempt, CreateOutcome, Creation, NonExecutionProof, RejectionCode, Task,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{decode, number, required};
use crate::{Result, StoreError};

pub(super) fn quarantine(
    db: &Connection,
    previous: &Task,
    next: &Task,
    sequence: i64,
) -> Result<()> {
    let Creation::Quarantined {
        attempt, observed, ..
    } = next.creation()
    else {
        return Err(StoreError::Corrupt);
    };
    if matches!(previous.creation(), Creation::Quarantined { .. }) {
        // Additional discoveries must never replace the first contradictory pair.
        let known = previous.writers().quarantined();
        let writer = next
            .writers()
            .quarantined()
            .iter()
            .find(|id| {
                known
                    .binary_search_by_key(&id.get(), |known| known.get())
                    .is_err()
            })
            .ok_or(StoreError::Corrupt)?;
        record(db, next, CreateOutcome::Bound(*writer), sequence)?;
        return Ok(());
    }
    let observation = record(db, next, observed, sequence)?;
    required(db.execute(
        "INSERT INTO quarantines (execution_id, attempt, recorded_id, observed_id)
         SELECT execution_id, attempt, evidence_id, ?3 FROM evidence
         WHERE execution_id=?1 AND attempt=?2 AND source='projection' AND evidence_id < ?3",
        [
            number(next.execution().id.get())?,
            number(attempt.get())?,
            observation,
        ],
    )?)
}

pub(super) fn record(
    db: &Connection,
    task: &Task,
    outcome: CreateOutcome,
    sequence: i64,
) -> Result<i64> {
    let delivery = CreateAttempt {
        execution: task.execution(),
        number: task.last_attempt().ok_or(StoreError::Corrupt)?,
    };
    insert(db, delivery, outcome, sequence)
}

pub(super) fn insert(
    db: &Connection,
    delivery: CreateAttempt,
    outcome: CreateOutcome,
    sequence: i64,
) -> Result<i64> {
    let owner = delivery.execution;
    let execution = number(owner.id.get())?;
    let attempt = number(delivery.number.get())?;
    let (kind, binding, rejection, proof) = match outcome {
        CreateOutcome::Bound(id) => {
            let binding = number(id.get())?;
            if db
                .prepare_cached("SELECT 1 FROM bindings WHERE binding_id=?1")?
                .exists([binding])?
            {
                return Err(StoreError::UnmatchedEvidence);
            }
            required(db.execute(
                "INSERT INTO bindings (binding_id, execution_id, attempt, instance_id, instance_epoch)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![binding, execution, attempt, number(owner.session.instance.get())?,
                        number(owner.session.epoch.get())?],
            )?)?;
            ("bound", Some(binding), None, None)
        }
        CreateOutcome::Rejected(code) => ("rejected", None, Some(number(code.get())?), None),
        CreateOutcome::NotApplied(proof) => {
            let basis = match proof {
                NonExecutionProof::CompleteInventory => "complete_inventory",
                NonExecutionProof::IdempotencyRecord => "idempotency_record",
            };
            ("not_applied", None, None, Some(basis))
        }
    };
    // The durable event sequence identifies the projection fact. Read-only
    // inventory results have a separate origin and are deduplicated by lease.
    db.query_row(
        "INSERT INTO evidence (execution_id, attempt, source, source_id, kind, binding_id, rejection_code, proof)
         VALUES (?1, ?2, 'projection', ?3, ?4, ?5, ?6, ?7) RETURNING evidence_id",
        params![execution, attempt, sequence, kind, binding, rejection, proof],
        |row| row.get(0),
    ).optional()?.ok_or(StoreError::Corrupt)
}

pub(super) fn outcome(row: &Row<'_>) -> Result<CreateOutcome> {
    match row.get::<_, String>("kind")?.as_str() {
        "bound" => Ok(CreateOutcome::Bound(decode(
            row.get("binding_id")?,
            BindingId::new,
        )?)),
        "rejected" => Ok(CreateOutcome::Rejected(decode(
            row.get("rejection_code")?,
            RejectionCode::new,
        )?)),
        "not_applied" => match row.get::<_, String>("proof")?.as_str() {
            "complete_inventory" => Ok(CreateOutcome::NotApplied(
                NonExecutionProof::CompleteInventory,
            )),
            "idempotency_record" => Ok(CreateOutcome::NotApplied(
                NonExecutionProof::IdempotencyRecord,
            )),
            _ => Err(StoreError::Corrupt),
        },
        _ => Err(StoreError::Corrupt),
    }
}
