//! Match creation facts against the outbox and the first conflicting reply.
use super::{
    Connection, CreateAttempt, Creation, Result, Row, StoreError, Task, evidence, number, valid,
};
use ito_domain::{Binding, CreateOutcome, CreateRejection, Desired, NonExecution};

pub(super) fn replay_facts(
    db: &Connection,
    row: &Row<'_>,
    mut task: Task,
    attempt: CreateAttempt,
) -> Result<Task> {
    let mut query = db.prepare_cached(
        "SELECT evidence_id, kind, binding_id, rejection_code, proof FROM evidence
         WHERE execution_id=?1 AND attempt=?2 AND source='projection' ORDER BY evidence_id",
    )?;
    let mut facts = query.query([
        number(attempt.execution.id.get())?,
        number(attempt.number.get())?,
    ])?;
    let recorded = row.get::<_, Option<i64>>("recorded_id")?;
    let observed = row.get::<_, Option<i64>>("observed_id")?;
    let Some(first) = facts.next()? else {
        return Ok(task);
    };
    let first_id = first.get::<_, i64>("evidence_id")?;
    task = match evidence::outcome(first)? {
        CreateOutcome::Bound(id) => valid(task.bind(Binding { attempt, id }))?.0,
        CreateOutcome::Rejected(reason) => {
            valid(task.reject_create(CreateRejection { attempt, reason }))?
        }
        CreateOutcome::NotApplied(proof) => {
            valid(task.confirm_non_execution(NonExecution { attempt, proof }))?
        }
    };
    let mut second_id = None;
    while let Some(fact) = facts.next()? {
        second_id.get_or_insert(fact.get::<_, i64>("evidence_id")?);
        task = valid(task.compare_create_outcome(attempt, evidence::outcome(fact)?))?
            .ok_or(StoreError::Corrupt)?
            .0;
    }
    if observed != second_id || recorded != second_id.map(|_| first_id) {
        return Err(StoreError::Corrupt);
    }
    Ok(task)
}

pub(super) fn action_matches(row: &Row<'_>, task: &Task) -> Result<bool> {
    let state: String = row.get("state")?;
    let original = match task.creation() {
        Creation::Ready => return Ok(state == "ready"),
        Creation::Superseded => return Ok(state == "superseded"),
        Creation::Dispatching(_) => return Ok(state == "dispatching"),
        Creation::Uncertain(_) => return Ok(state == "uncertain"),
        Creation::Bound(_, id) => CreateOutcome::Bound(id),
        Creation::Rejected(_, code) => CreateOutcome::Rejected(code),
        Creation::Quarantined { recorded, .. } => recorded,
    };
    match original {
        CreateOutcome::Bound(id) => {
            Ok(state == "confirmed" && row.get::<_, Option<u64>>("binding_id")? == Some(id.get()))
        }
        CreateOutcome::Rejected(reason) => Ok(state == "confirmed"
            && row.get::<_, Option<u64>>("rejection_code")? == Some(reason.get())),
        CreateOutcome::NotApplied(_) => {
            Ok(state == "ready" || (state == "superseded" && task.desired() == Desired::Removed))
        }
    }
}
