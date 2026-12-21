//! An intact digest proves the original flush. It cannot rule out a later
//! resume, or turn a retained fallback into the writer's terminal reading.

use crate::{Result, StoreError};
use ito_domain::{Binding, SharingStats};
use ito_ports::checkpoint::MeterBaseline;
use rusqlite::Connection;

fn last_resume(db: &Connection, binding: Binding) -> Result<u64> {
    Ok(db
        .prepare_cached(
            "SELECT coalesce(max(control_id),0) FROM possible_resumes
                 WHERE execution_id=?1 AND binding_id=?2",
        )?
        .query_row(
            [binding.attempt.execution.id.get(), binding.id.get()],
            |row| row.get(0),
        )?)
}

pub(super) fn watermark(db: &Connection, baseline: &MeterBaseline) -> Result<Option<u64>> {
    match baseline {
        MeterBaseline::Open(_) => Ok(None),
        MeterBaseline::Drained(stats) => last_resume(db, stats.last_sample().binding).map(Some),
    }
}

pub(super) fn rebuild(
    db: &Connection,
    serial: u64,
    watermark: Option<u64>,
    stats: SharingStats,
) -> Result<MeterBaseline> {
    let Some(saved) = watermark else {
        return Ok(MeterBaseline::Open(stats));
    };
    let binding = stats.last_sample().binding;
    let latest = last_resume(db, binding)?;
    if latest < saved {
        return Err(StoreError::Corrupt);
    }
    let newer = db
        .prepare_cached("SELECT 1 FROM checkpoints WHERE execution_id=?1 AND serial>?2")?
        .exists([binding.attempt.execution.id.get(), serial])?;
    if saved == latest && !newer {
        Ok(MeterBaseline::Drained(stats))
    } else {
        Ok(MeterBaseline::Open(stats))
    }
}
