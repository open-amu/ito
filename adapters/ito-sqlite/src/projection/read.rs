//! Rebuild through the same transitions as a live task. The stored projection
//! and first conflict are checked independently of the facts used to rebuild it.

use ito_domain::{
    Attempt, Binding, ControlVersion, CreateAttempt, CreateOutcome, CreateRejection, Creation,
    Desired, DomainError, Download, Execution, ExecutionId, Generation, InstanceEpoch, InstanceId,
    NonExecution, OutputId, Revision, Session, SourceId, Task, TaskId,
};
use ito_ports::store::Claim;
use rusqlite::{Connection, Row};

use super::{decode, evidence, history, number};
use crate::{Result, StoreError};

fn execution(row: &Row<'_>) -> Result<Execution> {
    Ok(Execution {
        task: decode(row.get("task_id")?, TaskId::new)?,
        id: decode(row.get("execution_id")?, ExecutionId::new)?,
        generation: decode(row.get("generation")?, Generation::new)?,
        session: Session {
            instance: decode(row.get("instance_id")?, InstanceId::new)?,
            epoch: decode(row.get("instance_epoch")?, InstanceEpoch::new)?,
        },
    })
}

pub(crate) fn claim(db: &Connection, output: OutputId) -> Result<Claim> {
    let mut query = db.prepare_cached(
        "SELECT c.task_id, c.execution_id, x.generation, x.instance_id, x.instance_epoch
         FROM claims c LEFT JOIN executions x USING (execution_id, task_id) WHERE c.output_id=?1",
    )?;
    let mut rows = query.query([number(output.get())?])?;
    match rows.next()? {
        Some(row) => Ok(Claim::Held {
            output,
            owner: execution(row)?,
        }),
        None => Ok(Claim::Free(output)),
    }
}

pub(crate) fn task(db: &Connection, id: TaskId) -> Result<Option<Task>> {
    let mut query = db.prepare_cached(
        "SELECT t.*, x.execution_id, x.generation, x.instance_id, x.instance_epoch,
                o.state, o.binding_id, o.rejection_code, o.last_attempt, a.dispatch_revision,
                a.dispatch_control_version, a.was_uncertain, q.recorded_id, q.observed_id
         FROM tasks t
         LEFT JOIN executions x ON x.task_id=t.task_id AND x.active=1
         LEFT JOIN outbox o ON o.execution_id=x.execution_id AND o.kind='create'
         LEFT JOIN attempts a ON a.execution_id=x.execution_id AND a.attempt=o.last_attempt
         LEFT JOIN quarantines q ON q.execution_id=x.execution_id AND q.attempt=o.last_attempt
         WHERE t.task_id=?1",
    )?;
    let mut rows = query.query([number(id.get())?])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let owner = execution(row)?;
    let download = Download {
        source: decode(row.get("source_id")?, SourceId::new)?,
        output: decode(row.get("output_id")?, OutputId::new)?,
    };
    let mut task = match row.get::<_, Option<i64>>("last_attempt")? {
        None => Task::new(id, owner.id, owner.session, download),
        Some(value) => {
            let attempt = CreateAttempt {
                execution: owner,
                number: decode(value, Attempt::new)?,
            };
            let revision = decode(row.get("dispatch_revision")?, Revision::new)?;
            let mut task = valid(Task::rebuild_dispatch(download, attempt, revision))?;
            if row.get::<_, bool>("was_uncertain")? {
                task = valid(task.mark_uncertain(attempt))?;
            }
            history::rebuild(db, replay_facts(db, row, task, attempt)?, attempt)?
        }
    };
    if row.get::<_, bool>("frozen_after_restore")? {
        task = valid(task.freeze_after_restore())?;
    }
    let desired = match row.get::<_, String>("desired")?.as_str() {
        "run" => Desired::Run,
        "paused" => Desired::Paused,
        "removed" => Desired::Removed,
        _ => return Err(StoreError::Corrupt),
    };
    let dispatched = match task.last_attempt() {
        Some(_) => decode(row.get("dispatch_control_version")?, ControlVersion::new)?,
        None => ControlVersion::INITIAL,
    };
    let control_version = decode(row.get("control_version")?, ControlVersion::new)?;
    task = valid(task.rebuild_intent(
        dispatched,
        control_version,
        desired,
        row.get("pause_requests")?,
        row.get("resume_requests")?,
    ))?;
    task = valid(task.rebuild_progress(
        row.get("verified_cycles")?,
        row.get("pause_changes")?,
        &super::pause::read(db, owner)?,
        row.get("released")?,
    ))?;
    task = crate::selection::rebuild(
        db,
        task,
        dispatched,
        row.get("verified_cycles")?,
        row.get("pause_requests")?,
        row.get("resume_requests")?,
    )?;
    if task.execution() != owner
        || task.revision().get() != row.get::<_, u64>("revision")?
        || task.control_version().get() != row.get::<_, u64>("control_version")?
        || !action_matches(row, &task)?
    {
        return Err(StoreError::Corrupt);
    }
    Ok(Some(task))
}

fn valid<T>(result: std::result::Result<T, DomainError>) -> Result<T> {
    result.map_err(|_| StoreError::Corrupt)
}

fn replay_facts(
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

fn action_matches(row: &Row<'_>, task: &Task) -> Result<bool> {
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
