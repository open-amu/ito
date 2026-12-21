//! Durable delivery identity, including the epoch in which it was issued.

pub(super) mod kind;

use ito_domain::{Attempt, Binding};
use ito_ports::{
    control::{Action, ActionKind, Pending, Proposal},
    store::{History, StoreEpoch},
};
use rusqlite::{Connection, OptionalExtension, params};

use super::{children, required, stop};
use crate::{Result, StoreError, authority, writer::CommitCheck};

// Only the fresh, still unclaimed dispatch may be handed to the caller.
// Lookup checks the entire key, including the concrete selection version.
fn unclaimed(db: &Connection, action: Action) -> Result<Option<Delivery>> {
    authority::check_history(db, action.history)?;
    Ok(lookup(db, action)?.filter(|row| !row.superseded && row.state == "dispatching"))
}

pub(super) const GRANT: CommitCheck<Action> = CommitCheck {
    confirm: |db, action| Ok(unclaimed(db, *action)?.is_some()),
    abandon: |db, action| {
        // The original worker never received this key, so no send was
        // possible. Only this process can prove that. A restart must inspect.
        if let Some(row) = unclaimed(db, *action)? {
            if let Some(attempt) = row.stop_attempt {
                stop::resolve(db, action.binding, attempt, false)?;
            }
            row.set_state(db, *action, "unpublished", None)?;
        }
        Ok(())
    },
};

pub(super) fn reserve(db: &Connection, history: History, proposal: Proposal) -> Result<Action> {
    let binding = proposal.binding();
    let kind = proposal.kind();
    let attempt = match kind {
        ActionKind::Stop => Some(stop::dispatch(db, binding)?),
        ActionKind::Pause | ActionKind::Resume | ActionKind::Select(_) => None,
    };
    if let Some(previous) = proposal.interrupted_selection() {
        stop::interrupt_selection(db, previous)?;
    }
    let (name, manifest_id, selection_version) = kind::encode(kind);
    let id = db.query_row(
        "INSERT INTO control_actions(issued_epoch,execution_id,binding_id,kind,state,stop_attempt,
                                      manifest_id,selection_version)
         VALUES (?1,?2,?3,?4,'dispatching',?5,?6,?7) RETURNING control_id",
        params![history.epoch.get(), binding.attempt.execution.id.get(), binding.id.get(),
                name, attempt, manifest_id, selection_version],
        |row| row.get(0),
    ).optional()?.ok_or(StoreError::Corrupt)?;
    Ok(Action {
        history,
        binding,
        id,
        kind,
        legacy_stop_attempt: None,
    })
}

pub(crate) fn pending(
    db: &Connection,
    history: History,
    binding: Binding,
) -> Result<Option<Pending>> {
    let mut query = db.prepare_cached(
        "SELECT control_id, issued_epoch, kind, state, legacy_stop_attempt, child_count,
                manifest_id, selection_version FROM control_actions
         WHERE binding_id=?1 AND superseded_epoch IS NULL AND state IN ('dispatching','uncertain','stopping')",
    )?;
    let mut rows = query.query([binding.id.get()])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    if row.get::<_, String>("state")? == "dispatching" {
        return Ok(Some(Pending::Dispatching));
    }
    let kind = kind::decode(row)?;
    let epoch = StoreEpoch::new(row.get("issued_epoch")?).ok_or(StoreError::Corrupt)?;
    let legacy_stop_attempt = row
        .get::<_, Option<u64>>("legacy_stop_attempt")?
        .map(|number| Attempt::new(number).ok_or(StoreError::Corrupt))
        .transpose()?;
    let action = Action {
        history: History { epoch, ..history },
        binding,
        id: row.get("control_id")?,
        kind,
        legacy_stop_attempt,
    };
    let offset = children::next_offset(db, action.id, row.get("child_count")?)?;
    Ok(Some(Pending::Inspect { action, offset }))
}

/// Loaded by the verified action key, never by native ID.
pub(super) struct Delivery {
    pub state: String,
    pub stop_attempt: Option<i64>,
    pub child_count: Option<usize>,
    pub superseded: bool,
}

pub(super) fn lookup(db: &Connection, action: Action) -> Result<Option<Delivery>> {
    let binding = action.binding;
    let owner = binding.attempt.execution;
    let (name, manifest_id, selection_version) = kind::encode(action.kind);
    // A handoff retires the old writer's action keys. Even a delayed
    // selection readback must stay inert after ownership moves.
    // Invalid or over-wide values cannot name a persisted lifetime.
    if [
        action.id.get(),
        action.history.epoch.get(),
        owner.id.get(),
        owner.task.get(),
        owner.session.instance.get(),
        owner.session.epoch.get(),
        owner.generation.get(),
        binding.id.get(),
        binding.attempt.number.get(),
        action.legacy_stop_attempt.map_or(0, Attempt::get),
        manifest_id.unwrap_or_default(),
        selection_version.unwrap_or_default(),
    ]
    .iter()
    .any(|&v| i64::try_from(v).is_err())
    {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT a.state,a.stop_attempt,a.child_count,(a.superseded_epoch IS NOT NULL OR x.active=0)
         FROM control_actions a JOIN bindings b USING(execution_id,binding_id)
         JOIN executions x USING(execution_id,instance_id,instance_epoch)
         WHERE a.control_id=?1 AND a.issued_epoch=?2 AND a.kind=?3
           AND a.binding_id=?4 AND a.execution_id=?5 AND b.attempt=?6
           AND x.task_id=?7 AND x.generation=?8 AND x.instance_id=?9 AND x.instance_epoch=?10
           AND a.legacy_stop_attempt IS ?11
           AND a.manifest_id IS ?12 AND a.selection_version IS ?13",
            params![
                action.id.get(),
                action.history.epoch.get(),
                name,
                binding.id.get(),
                owner.id.get(),
                binding.attempt.number.get(),
                owner.task.get(),
                owner.generation.get(),
                owner.session.instance.get(),
                owner.session.epoch.get(),
                action.legacy_stop_attempt.map(Attempt::get),
                manifest_id,
                selection_version,
            ],
            |row| {
                Ok(Delivery {
                    state: row.get(0)?,
                    stop_attempt: row.get(1)?,
                    child_count: row.get(2)?,
                    superseded: row.get(3)?,
                })
            },
        )
        .optional()?)
}

impl Delivery {
    pub(super) fn not_applied(&self, db: &Connection, action: Action) -> Result<()> {
        if let Some(attempt) = self.stop_attempt {
            stop::resolve(db, action.binding, attempt, false)?;
        }
        self.set_state(db, action, "not_applied", None)
    }

    pub(super) fn set_state(
        &self,
        db: &Connection,
        action: Action,
        next: &str,
        count: Option<usize>,
    ) -> Result<()> {
        required(db.execute(
            "UPDATE control_actions SET state=?1,child_count=?2 WHERE control_id=?3 AND state=?4",
            params![next, count, action.id.get(), self.state],
        )?)
    }

    pub(super) fn uncertain(&self, db: &Connection, action: Action) -> Result<()> {
        if self.state == "dispatching" {
            if let Some(attempt) = self.stop_attempt {
                stop::uncertain(db, action.binding, attempt)?;
            }
            self.set_state(db, action, "uncertain", None)?;
        }
        Ok(())
    }
}
