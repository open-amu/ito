//! A direct reader can withdraw coverage exactly once per retirement.
//! Resolve a lost COMMIT reply before another job can reuse that key.

use super::{CheckedWrite, CommitPlan, Result, StoreError, Write, WriteAuthority};
use crate::writer::CommitCheck;
use ito_domain::{ExecutionId, FileSpan, Revision, Task};
use rusqlite::{Connection, params};

pub(crate) struct Record {
    execution: ExecutionId,
    revision: Revision,
    piece: u32,
}

/// Recheck the submitted plan against the authorized task and file.
/// CheckedWrite separately checks the plan's own task and current claim.
pub(crate) fn record(
    db: &Connection,
    task: &Task,
    file: FileSpan,
    plan: &CommitPlan,
) -> Result<Record> {
    let Write::InvalidateCompletion(piece) = *plan.write() else {
        return Err(StoreError::InvalidPlan);
    };
    if plan.expected() != Some(task) {
        return Err(StoreError::StalePlan);
    }
    let end = file
        .offset()
        .checked_add(file.length())
        .ok_or(StoreError::OutOfRange)?;
    let pieces = file.offset() / file.piece_length()..end.div_ceil(file.piece_length());
    if file.length() == 0 || !pieces.contains(&u64::from(piece)) {
        return Err(StoreError::OutOfRange);
    }
    CheckedWrite::new(plan, WriteAuthority::Playback)?.record(db)?;
    Ok(Record {
        execution: task.execution().id,
        revision: plan.next().revision(),
        piece,
    })
}

pub(crate) const CHECK: CommitCheck<Record> = CommitCheck {
    confirm: |db, record| {
        Ok(db
            .prepare_cached(
                "SELECT 1 FROM completion_invalidations
                 WHERE execution_id=?1 AND revision=?2 AND piece_index=?3",
            )?
            .exists(params![
                record.execution.get(),
                record.revision.get(),
                record.piece
            ])?)
    },
    // No send right to abandon. An unconfirmed observation can only
    // remove coverage. The next task read resolves the current state.
    abandon: |_, _| Ok(()),
};
