//! Retain incomplete stop pages and unanswered priorities as history.
//! Independent process evidence, never an invented reply, ends the lifetime.

mod creation;

use super::{Group, record::exact, scope};
use crate::{Result, SqliteStore, StoreError, commit, control, files};
use ito_domain::{Binding, Desired, Selection, SelectionStatus, Task};
use ito_ports::{
    checkpoint::{Checkpoint, ExitTarget, SessionExit, SessionExitStore},
    control::{ActionKind, Pending},
    files::{DrainLease, FileRoot, Manifest, Payload, PayloadLease, PayloadRoot, WriteLease},
    store::{CommitPlan, History, StoreFailure, Write},
};
use rusqlite::{Connection, params};

pub(super) fn check(
    db: &Connection,
    history: History,
    task: &Task,
    exit: &SessionExit,
) -> Result<Option<(Binding, Option<Pending>)>> {
    scope::verify(db, history, task)?;
    if !exit.matches(history, task) {
        return Err(StoreError::StalePlan);
    }
    let binding = match exit.target() {
        ExitTarget::Bound(binding) => binding,
        ExitTarget::Uncertain(attempt) => {
            creation::check(db, task, attempt)?;
            return Ok(None);
        }
    };
    scope::active(db, binding)?;
    let pending = control::pending(db, history, binding)?;
    if matches!(pending, Some(Pending::Dispatching)) {
        return Err(StoreError::StalePlan);
    }
    Ok(Some((binding, pending)))
}

fn previous(
    db: &Connection,
    history: History,
    task: &Task,
    exit: &SessionExit,
) -> Result<(Group, Option<ito_domain::CheckpointSerial>)> {
    let Some((binding, pending)) = check(db, history, task, exit)? else {
        let (group, serial) = creation::source(db, task)?;
        return Ok((group, Some(serial)));
    };
    let Some(SelectionStatus::Pending(next)) = task.selection() else {
        return Err(StoreError::StalePlan);
    };
    let key = task.confirmed_selection().ok_or(StoreError::StalePlan)?;
    if task.desired() == Desired::Removed || task.checkpoint_serial().is_none() {
        return Err(StoreError::StalePlan);
    }
    match pending {
        None => {}
        Some(Pending::Inspect { action, offset: 0 })
            if action.history == history
                && action.binding == binding
                && action.legacy_stop_attempt.is_none()
                && action.kind == ActionKind::Select(next) => {}
        Some(Pending::Inspect { .. } | Pending::Dispatching) => return Err(StoreError::StalePlan),
    }
    Ok((scope::read(db, binding, key)?, None))
}

pub(super) fn sealed(
    db: &Connection,
    history: History,
    task: &Task,
    exit: &SessionExit,
) -> Result<(Group, Option<Checkpoint>)> {
    let (group, serial) = previous(db, history, task, exit)?;
    let saved = match serial {
        Some(serial) => Some(exact(db, history, task.download(), &group, serial)?),
        None => group.latest(db, history, task)?,
    };
    Ok((group, saved))
}

pub(super) fn record(
    db: &Connection,
    history: History,
    exit: &SessionExit,
    plan: &CommitPlan,
) -> Result<()> {
    let purpose = match plan.write() {
        Write::Restart(..) => "restart",
        Write::Release => "release",
        _ => return Err(StoreError::InvalidPlan),
    };
    let binding = match exit.target() {
        ExitTarget::Bound(binding) => binding,
        ExitTarget::Uncertain(attempt) => {
            return creation::record(db, history, attempt, exit.successor(), purpose);
        }
    };
    db.execute(
        "INSERT INTO session_exits(execution_id,binding_id,issued_epoch,successor_epoch,purpose)
         VALUES(?1,?2,?3,?4,?5)",
        params![
            binding.attempt.execution.id.get(),
            binding.id.get(),
            history.epoch.get(),
            exit.successor().epoch.get(),
            purpose
        ],
    )?;
    Ok(())
}

fn release(
    db: &Connection,
    history: History,
    plan: &CommitPlan,
    exit: &SessionExit,
    manifest: &Manifest,
) -> Result<bool> {
    let task = plan.expected().ok_or(StoreError::InvalidPlan)?;
    if task.desired() != Desired::Removed || !matches!(plan.write(), Write::Release) {
        return Err(StoreError::InvalidPlan);
    }
    let bound = check(db, history, task, exit)?;
    let execution = task.execution().id;
    files::check_held(db, execution, manifest)?;
    record(db, history, exit, plan)?;
    if let Some((binding, _)) = bound
        && db.execute(
            "UPDATE bindings SET active=0 WHERE execution_id=?1 AND binding_id=?2 AND active=1",
            [execution.get(), binding.id.get()],
        )? != 1
    {
        return Err(StoreError::StalePlan);
    }
    commit::release_retired(db, plan)
}

impl SessionExitStore for SqliteStore {
    fn exit_group(
        &self,
        history: History,
        task: &Task,
        exit: &SessionExit,
    ) -> std::result::Result<(Selection, Manifest, Vec<Payload>), StoreFailure> {
        self.read(|db| {
            let (group, _) = previous(db, history, task, exit)?;
            Ok((group.choice, group.base, group.payloads))
        })
        .map_err(Into::into)
    }

    fn exit_checkpoint(
        &self,
        history: History,
        task: &Task,
        exit: &SessionExit,
    ) -> std::result::Result<Option<Checkpoint>, StoreFailure> {
        self.read(|db| Ok(sealed(db, history, task, exit)?.1))
            .map_err(Into::into)
    }

    fn restart_after_exit<F: PayloadRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        exit: SessionExit,
        lease: &WriteLease<F>,
        pins: &PayloadLease<F>,
        content_id: Option<ito_ports::sources::ContentId>,
    ) -> std::result::Result<(), StoreFailure> {
        self.grant_restart(history, plan, lease, pins, content_id, Some(exit))
    }

    fn release_after_exit<F: FileRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        exit: SessionExit,
        lease: &DrainLease<F>,
    ) -> std::result::Result<bool, StoreFailure> {
        let (profile, manifest) = lease.verified();
        if profile != history.profile {
            return Err(StoreFailure::Unauthorized);
        }
        self.check_process_registration(exit.successor())?;
        let manifest = manifest.clone();
        self.writer
            .submit(true, move |db| {
                release(db, history, &plan, &exit, &manifest)
            })
            .map_err(Into::into)
    }
}
