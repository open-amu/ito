//! A checkpoint is meaningful only for the current confirmed selection
//! and the exact writer that observed it. Recheck both inside the commit.

mod baseline;
mod origin;
mod record;
mod restart;
mod scope;
mod shutdown;
pub(crate) use shutdown::verify_shutdown;
#[cfg(test)]
mod tests;
mod validate;

use crate::{Result, SqliteStore, StoreError, authority, commit};
use ito_domain::{Binding, ExecutionId, Selection, SharingStats, Task};
use ito_ports::{
    checkpoint::{Checkpoint, CheckpointStore, GroupSize},
    files::{Manifest, Payload, PayloadLease, PayloadRoot, WriteLease},
    store::{CommitPlan, History, StoreFailure, Write},
};
pub(crate) use origin::rebuild;
pub(crate) use restart::{handoff, inherit};
use rusqlite::Connection;
use scope::current;
pub(crate) use validate::{validate, validate_sources, verify_v8};

struct Group {
    binding: Binding,
    choice: Selection,
    base: Manifest,
    payloads: Vec<Payload>,
}

impl Group {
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
        record::load(
            db,
            history,
            task.download(),
            self.binding,
            &self.choice,
            &self.base,
            &self.payloads,
        )
    }
}

impl CheckpointStore for SqliteStore {
    fn group_size(
        &self,
        history: History,
        task: &Task,
    ) -> std::result::Result<GroupSize, StoreFailure> {
        self.read(|db| scope::size(db, history, task))
            .map_err(Into::into)
    }

    fn group(
        &self,
        history: History,
        task: &Task,
    ) -> std::result::Result<(Selection, Manifest, Vec<Payload>), StoreFailure> {
        self.read(|db| {
            let group = if scope::awaiting_inheritance(task) {
                scope::waiting_group(db, history, task)?.0
            } else {
                current(db, history, task)?
            };
            Ok((group.choice, group.base, group.payloads))
        })
        .map_err(Into::into)
    }

    fn checkpoint(
        &self,
        history: History,
        task: &Task,
    ) -> std::result::Result<Option<Checkpoint>, StoreFailure> {
        self.read(|db| current(db, history, task)?.latest(db, history, task))
            .map_err(Into::into)
    }

    fn restart_group(
        &self,
        history: History,
        task: &Task,
    ) -> std::result::Result<(Selection, Manifest, Vec<Payload>), StoreFailure> {
        if scope::awaiting_inheritance(task) {
            return self.group(history, task);
        }
        self.read(|db| {
            let group = scope::for_restart(db, history, task)?;
            Ok((group.choice, group.base, group.payloads))
        })
        .map_err(Into::into)
    }

    fn restart_checkpoint(
        &self,
        history: History,
        task: &Task,
    ) -> std::result::Result<Option<Checkpoint>, StoreFailure> {
        self.read(|db| scope::for_restart(db, history, task)?.latest(db, history, task))
            .map_err(Into::into)
    }

    fn baseline(
        &self,
        history: History,
        task: &Task,
    ) -> std::result::Result<Option<SharingStats>, StoreFailure> {
        self.read(|db| baseline::load(db, history, task))
            .map_err(Into::into)
    }

    fn save_checkpoint(
        &self,
        history: History,
        plan: CommitPlan,
    ) -> std::result::Result<(), StoreFailure> {
        self.writer
            .transact(move |db| {
                let Write::Checkpoint(snapshot) = plan.write() else {
                    return Err(StoreError::InvalidPlan);
                };
                let task = plan.expected().ok_or(StoreError::InvalidPlan)?;
                let group = current(db, history, task)?;
                if snapshot.selection() != &group.choice || snapshot.binding() != group.binding {
                    return Err(StoreError::InvalidPlan);
                }
                record::save(
                    db,
                    history,
                    task.download(),
                    snapshot,
                    &group.base,
                    &group.payloads,
                )?;
                commit::checkpoint(db, &plan)
            })
            .map_err(Into::into)
    }

    fn candidates(
        &self,
        history: History,
        task: &Task,
    ) -> std::result::Result<Checkpoint, StoreFailure> {
        self.read(|db| {
            if scope::awaiting_inheritance(task) {
                return Ok(scope::waiting(db, history, task)?.1);
            }
            let group = current(db, history, task)?;
            origin::candidates(db, history, task, &group)
        })
        .map_err(Into::into)
    }

    fn next_execution(&self, history: History) -> std::result::Result<ExecutionId, StoreFailure> {
        self.read(|db| {
            authority::check_history(db, history)?;
            restart::next_execution(db, history)
        })
        .map_err(Into::into)
    }

    fn restart<F: PayloadRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        lease: &WriteLease<F>,
        pins: &PayloadLease<F>,
    ) -> std::result::Result<(), StoreFailure> {
        let (profile, base) = lease.verified();
        let (payload_profile, payload_base, payloads) = pins.verified();
        if profile != history.profile || payload_profile != profile || payload_base != base {
            return Err(StoreFailure::Unauthorized);
        }
        let base = base.clone();
        let payloads = payloads.to_vec();
        self.writer
            .transact(move |db| restart::grant(db, history, &plan, &base, &payloads))
            .map_err(Into::into)
    }
}
