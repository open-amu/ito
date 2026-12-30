//! A checkpoint is meaningful only for the current confirmed selection
//! and the exact writer that observed it. Recheck both inside the commit.

mod baseline;
mod columns;
mod exit;
mod files;
pub(crate) use files::file_progress;
mod origin;
mod record;
mod restart;
mod retirement;
mod scope;
mod sharing;
pub(crate) use sharing::{sharing_due, validate_sharing};
mod shutdown;
mod store;
pub(crate) use shutdown::verify_shutdown;
#[cfg(test)]
mod tests;
mod validate;

use crate::{Result, StoreError};
use ito_domain::{Binding, Selection, Task};
use ito_ports::{
    checkpoint::Checkpoint,
    files::{Manifest, Payload},
    store::History,
};
pub(crate) use origin::rebuild;
pub(crate) use restart::{check_payload_mapping, handoff, inherit, retire};
use rusqlite::Connection;
pub(crate) use validate::{validate, validate_sources, verify_v8};

struct Group {
    binding: Binding,
    choice: Selection,
    base: Manifest,
    payloads: Vec<Payload>,
}

impl Group {
    fn save(
        &self,
        db: &Connection,
        history: History,
        task: &Task,
        snapshot: &Checkpoint,
    ) -> Result<()> {
        if snapshot.selection() != &self.choice || snapshot.binding() != self.binding {
            return Err(StoreError::InvalidPlan);
        }
        record::save(
            db,
            history,
            task.download(),
            snapshot,
            &self.base,
            &self.payloads,
        )
    }

    fn latest(&self, db: &Connection, history: History, task: &Task) -> Result<Option<Checkpoint>> {
        if task.checkpoint_serial().is_none() {
            return Ok(None);
        }
        match self.load(db, history, task) {
            Ok(snapshot) => Ok(Some(snapshot)),
            Err(StoreError::StalePlan) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn load(&self, db: &Connection, history: History, task: &Task) -> Result<Checkpoint> {
        let snapshot = record::load(
            db,
            history,
            task.download(),
            self.binding,
            &self.choice,
            &self.base,
            &self.payloads,
        )?;
        if task.checkpoint_serial() == Some(snapshot.serial()) {
            record::check_completion(task, &snapshot)?;
        }
        Ok(snapshot)
    }
}
