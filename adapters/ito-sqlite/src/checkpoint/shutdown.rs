//! Shutdown must confirm the named final serial. An intact predecessor
//! is useful for restart but cannot acknowledge the final flush.

use super::{record, scope};
use crate::{Result, StoreError};
use ito_domain::{Binding, CheckpointSerial, Task};
use ito_ports::{checkpoint::MeterBaseline, store::History};
use rusqlite::Connection;

pub(crate) fn verify_shutdown(
    db: &Connection,
    history: History,
    task: &Task,
    binding: Binding,
    serial: CheckpointSerial,
) -> Result<()> {
    let group = scope::current(db, history, task)?;
    if group.binding != binding || task.checkpoint_serial() != Some(serial) {
        return Err(StoreError::StalePlan);
    }
    let saved = record::exact(db, history, task.download(), &group, serial)?;
    if !matches!(saved.baseline(), MeterBaseline::Drained(_)) {
        return Err(StoreError::StalePlan);
    }
    Ok(())
}
