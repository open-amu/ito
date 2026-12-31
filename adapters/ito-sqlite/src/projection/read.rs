//! Rebuild through the same transitions as a live task. The stored projection
//! and first conflict are checked independently of the facts used to rebuild it.

mod recheck;
mod replay;
mod retirement;
use ito_domain::{
    Attempt, ControlVersion, CreateAttempt, Creation, Desired, DomainError, Download, Execution,
    ExecutionId, Generation, InstanceEpoch, InstanceId, OutputId, Revision, Session, SourceId,
    Task, TaskId,
};
use ito_ports::store::Claim;
use replay::{action_matches, replay_facts};
use rusqlite::{Connection, Row};

use super::{decode, evidence, history, number};
use crate::{Result, StoreError};

pub(crate) fn execution(row: &Row<'_>) -> Result<Execution> {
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
                a.dispatch_control_version, a.was_uncertain, q.recorded_id, q.observed_id,
                CASE WHEN x.generation=1 THEN (
                    SELECT p.operation_id FROM selections s JOIN operations p USING(operation_id)
                     WHERE s.execution_id=x.execution_id AND s.selection_version=1
                       AND p.kind='create') END AS initial_operation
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
    let retirement = retirement::load(db, owner)?;
    // Preflight from v7 can read the first operation. Only an add has
    // an initial choice on create, so only that path needs the v17 table.
    let start = row
        .get::<_, Option<u64>>("initial_operation")?
        .map(|operation| crate::selection::start(db, owner.task, operation))
        .transpose()?;
    let modern = row.as_ref().column_index("recheck").is_ok();
    let mut check_attempt = None;
    let mut task = match row.get::<_, Option<i64>>("last_attempt")? {
        None => match retirement {
            Some(edge) => edge.ready(db, download, owner)?,
            None => Task::new(id, owner.id, owner.session, download),
        },
        Some(value) => {
            let attempt = CreateAttempt {
                execution: owner,
                number: decode(value, Attempt::new)?,
            };
            let revision = decode(row.get("dispatch_revision")?, Revision::new)?;
            let mut task = if let Some(edge) = retirement {
                edge.dispatched(download, attempt, revision)?
            } else if owner.generation == Generation::FIRST {
                valid(Task::rebuild_dispatch(download, attempt, revision))?
            } else {
                crate::checkpoint::rebuild(db, download, attempt, revision)?
            };
            if modern {
                (task, check_attempt) = recheck::dispatch(db, task)?;
            }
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
        None => retirement.map_or(ControlVersion::INITIAL, retirement::Edge::control_version),
    };
    let control_version = decode(row.get("control_version")?, ControlVersion::new)?;
    task = valid(task.rebuild_intent(
        dispatched,
        control_version,
        desired,
        row.get("pause_requests")?,
        row.get("resume_requests")?,
        start,
    ))?;
    let released = row.get::<_, bool>("released")?;
    let witnessed = released && matches!(task.creation(), Creation::Uncertain(_));
    task = valid(task.rebuild_progress(
        row.get("verified_cycles")?,
        row.get("pause_changes")?,
        &super::pause::read(db, owner)?,
        released && !witnessed,
    ))?;
    if witnessed {
        let number = task.last_attempt().ok_or(StoreError::Corrupt)?;
        if !db.prepare_cached(
            "SELECT 1 FROM committed_create_exits WHERE execution_id=?1 AND attempt=?2 AND purpose='release'",
        )?.exists([owner.id.get(), number.get()])? {
            return Err(StoreError::Corrupt);
        }
        task = valid(task.release_after_exit(CreateAttempt {
            execution: owner,
            number,
        }))?;
    }
    task = crate::selection::rebuild(
        db,
        task,
        dispatched,
        row.get("verified_cycles")?,
        row.get::<_, u64>("pause_requests")?
            .checked_add(if modern {
                row.get("check_commands")?
            } else {
                0
            })
            .ok_or(StoreError::Corrupt)?,
        row.get("resume_requests")?,
        start,
    )?;
    // v7 preflight reads the old schema before running the v8 migration.
    if row.as_ref().column_index("checkpoint_serial").is_ok()
        && let Some(serial) = row.get::<_, Option<u64>>("checkpoint_serial")?
    {
        task = valid(task.rebuild_checkpoint(
            ito_domain::CheckpointSerial::new(serial).ok_or(StoreError::Corrupt)?,
        ))?;
    }
    task = super::completion::rebuild(row, task)?;
    if modern {
        task = recheck::rebuild(db, row, task, check_attempt, dispatched)?;
    }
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
