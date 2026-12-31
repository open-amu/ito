//! Read only the current claim and require a fresh pair of physical
//! leases before handing the same group to a replacement execution.

use super::{
    baseline, origin, restart,
    scope::{self, current},
};
use crate::{SqliteStore, StoreError, authority, commit};
use ito_domain::{ExecutionId, Selection, Task};
use ito_ports::{
    checkpoint::{Checkpoint, CheckpointStore, GroupSize, MeterBaseline},
    files::{Manifest, Payload, PayloadLease, PayloadRoot, WriteLease},
    sources::ContentId,
    store::{CommitPlan, History, StoreFailure, Write},
};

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
    ) -> std::result::Result<Option<MeterBaseline>, StoreFailure> {
        self.read(|db| baseline::load(db, history, task))
            .map_err(Into::into)
    }

    fn save_checkpoint(
        &self,
        history: History,
        plan: CommitPlan,
    ) -> std::result::Result<(), StoreFailure> {
        let stop = self.sharing_stop(&plan)?;
        self.writer
            .transact(move |db| {
                let Write::Checkpoint(snapshot) = plan.write() else {
                    return Err(StoreError::InvalidPlan);
                };
                let task = plan.expected().ok_or(StoreError::InvalidPlan)?;
                let group = current(db, history, task)?;
                if task.rechecking() {
                    crate::sources::metainfo::status(db, task.execution().task)?
                        .check_recheck(snapshot)
                        .map_err(|_| StoreError::InvalidPlan)?;
                }
                group.save(db, history, task, snapshot)?;
                commit::checkpoint(db, &plan)?;
                super::sharing::save_stop(db, plan.next(), stop)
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
        content_id: Option<ContentId>,
    ) -> std::result::Result<(), StoreFailure> {
        self.grant_restart(history, plan, lease, pins, content_id, None)
    }
}

impl SqliteStore {
    pub(super) fn grant_restart<F: PayloadRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        lease: &WriteLease<F>,
        pins: &PayloadLease<F>,
        content_id: Option<ContentId>,
        retirement: Option<ito_ports::checkpoint::SessionExit>,
    ) -> std::result::Result<(), StoreFailure> {
        self.check_process_registration(plan.next().execution().session)?;
        let (profile, base) = lease.verified();
        let (payload_profile, payload_base, payloads) = pins.verified();
        if profile != history.profile || payload_profile != profile || payload_base != base {
            return Err(StoreFailure::Unauthorized);
        }
        let base = base.clone();
        let payloads = payloads.to_vec();
        self.writer
            .transact(move |db| {
                authority::check_history(db, history)?;
                crate::sources::metainfo::check_registration(
                    db,
                    plan.next().execution().task,
                    content_id,
                )?;
                restart::grant(db, history, &plan, &base, &payloads, retirement.as_ref())
            })
            .map_err(Into::into)
    }
}
