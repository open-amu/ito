//! Apply the changes to delivery history and writer observations for one checked write.

use ito_domain::{CreateAttempt, CreateOutcome, Creation, Removal, Revision, Task};
use ito_ports::store::Write;
use rusqlite::{Connection, params};

use super::{evidence, history, number, pause, required};
use crate::{Result, StoreError};

pub(super) fn effects(
    db: &Connection,
    previous: &Task,
    next: &Task,
    write: &Write,
    sequence: i64,
) -> Result<()> {
    let execution = number(next.execution().id.get())?;
    match write {
        Write::Create(..) => Err(StoreError::Corrupt),
        Write::RestoreVerified => pause::replace(db, next),
        Write::ObservedPause(binding, paused) => pause::save(db, *binding, *paused),
        Write::Remove(_, Removal::SupersedeCreate) => required(db.execute(
            "UPDATE outbox SET state='superseded'
             WHERE execution_id=?1 AND kind='create' AND state='ready'",
            [execution],
        )?),
        Write::RestoreHold => crate::selection::invalidate(db, previous),
        Write::SelectionConfirmed(_, key) => crate::selection::confirm(db, previous, *key),
        Write::SelectionRejected(_, key, reason) => {
            crate::selection::reject(db, previous, *key, *reason)
        }
        Write::ConfigureSharing(..)
        | Write::Recheck(_)
        | Write::FinishRecheck
        | Write::ReplaceMissing
        | Write::Select(..)
        | Write::Checkpoint(_)
        | Write::Sharing(..)
        | Write::Release
        | Write::Pause(_)
        | Write::Resume(_)
        | Write::Remove(
            _,
            Removal::NoPendingCreate
            | Removal::Stop(_)
            | Removal::Quarantine(_)
            | Removal::Reconcile(_),
        ) => Ok(()),
        Write::InvalidateCompletion(piece_index) => required(db.execute(
            "INSERT INTO completion_invalidations(execution_id,revision,event_seq,piece_index)
             VALUES(?1,?2,?3,?4)",
            params![
                execution,
                number(next.revision().get())?,
                sequence,
                piece_index
            ],
        )?),
        Write::Retire(_) => crate::checkpoint::retire(db, previous, next),
        Write::Restart(attempt, serial) => {
            if previous.execution() != next.execution() {
                crate::checkpoint::handoff(db, previous, next, *serial)?;
            }
            dispatch(db, *attempt, next.revision())
        }
        Write::Dispatch(attempt) => {
            if previous.inherited_selection()
                || (previous.latest_selection().is_none() && next.latest_selection().is_some())
            {
                crate::checkpoint::inherit(db, next.execution().id, None)?;
            }
            dispatch(db, *attempt, next.revision())
        }
        Write::Reconcile(attempt) => {
            let key = [execution, number(attempt.number.get())?];
            required(db.execute(
                "UPDATE attempts SET was_uncertain=1
                 WHERE execution_id=?1 AND attempt=?2 AND was_uncertain=0",
                key,
            )?)?;
            required(db.execute(
                "UPDATE outbox SET state='uncertain'
                 WHERE execution_id=?1 AND last_attempt=?2 AND kind='create' AND state='dispatching'",
                key,
            )?)
        }
        Write::Bind(_) | Write::Reject(_) | Write::NotApplied(_) => {
            let outcome = match (next.creation(), write) {
                (Creation::Bound(_, id), Write::Bind(_)) => CreateOutcome::Bound(id),
                (Creation::Rejected(_, code), Write::Reject(_)) => CreateOutcome::Rejected(code),
                (Creation::Ready | Creation::Superseded, Write::NotApplied(fact)) => {
                    CreateOutcome::NotApplied(fact.proof)
                }
                _ => return Err(StoreError::Corrupt),
            };
            evidence::record(db, next, outcome, sequence)?;
            finish(db, next)?;
            if let Creation::Bound(_, binding_id) = next.creation() {
                if previous.rechecking() && !previous.needs_full_recheck() {
                    crate::checkpoint::inherit(db, next.execution().id, Some(binding_id))?;
                } else if previous.latest_selection().is_some() {
                    crate::selection::bind(db, next.execution().id, binding_id)?;
                }
            }
            Ok(())
        }
        Write::Quarantine { observed, .. } => {
            evidence::quarantine(db, previous, next, *observed, sequence)
        }
        Write::HistoricalWriter(binding, _) => history::record(db, *binding, sequence),
    }
}

fn dispatch(db: &Connection, attempt: CreateAttempt, revision: Revision) -> Result<()> {
    let execution = number(attempt.execution.id.get())?;
    let delivery = number(attempt.number.get())?;
    required(db.execute(
        "INSERT INTO attempts (execution_id, attempt, effect_id, generation, instance_id, instance_epoch,
                               ordinal, dispatch_revision, dispatch_control_version, restart_intent, check_intent)
         SELECT x.execution_id, ?2, o.effect_id, x.generation, x.instance_id, x.instance_epoch,
                COALESCE(a.ordinal, 0) + 1, ?3, t.control_version,
                CASE WHEN x.generation>1 THEN t.desired END,
                CASE WHEN t.recheck='scanning' THEN t.desired END
         FROM executions x JOIN tasks t USING (task_id) JOIN outbox o USING (execution_id)
         LEFT JOIN attempts a ON a.execution_id=x.execution_id AND a.attempt=o.last_attempt
         WHERE x.execution_id=?1 AND o.kind='create' AND o.state='ready'",
        [execution, delivery, number(revision.get())?],
    )?)?;
    required(db.execute(
        "UPDATE outbox SET state='dispatching', last_attempt=?2
         WHERE execution_id=?1 AND kind='create' AND state='ready'",
        [execution, delivery],
    )?)
}

fn finish(db: &Connection, next: &Task) -> Result<()> {
    let (state, result, binding, reason) = match next.creation() {
        Creation::Bound(_, id) => ("confirmed", Some("applied"), Some(number(id.get())?), None),
        Creation::Rejected(_, code) => (
            "confirmed",
            Some("rejected"),
            None,
            Some(number(code.get())?),
        ),
        Creation::Ready => ("ready", None, None, None),
        Creation::Superseded => ("superseded", None, None, None),
        _ => return Err(StoreError::Corrupt),
    };
    let execution = number(next.execution().id.get())?;
    let attempt = number(next.last_attempt().ok_or(StoreError::Corrupt)?.get())?;
    required(db.execute(
        "UPDATE outbox SET state=?3, result=?4, binding_id=?5, rejection_code=?6
         WHERE execution_id=?1 AND last_attempt=?2 AND kind='create'
           AND state IN ('dispatching','uncertain')",
        params![execution, attempt, state, result, binding, reason],
    )?)?;
    let cancelled = db.execute(
        "UPDATE inventories SET status='cancelled', claimed=0
         WHERE execution_id=?1 AND attempt=?2",
        [execution, attempt],
    )?;
    if cancelled == 0 && db.prepare_cached(
        "SELECT 1 FROM inventories WHERE execution_id=?1 AND attempt=?2 AND status<>'cancelled'",
    )?.exists([execution, attempt])? {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
