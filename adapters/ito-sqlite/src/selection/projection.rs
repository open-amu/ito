//! Rebuild from the current head without scanning selections or prunable
//! events. Commands, confirmations and rejections contribute different revisions.

use crate::{Result, StoreError};
use ito_domain::{
    BindingId, ControlVersion, Desired, ManifestId, SelectionHistory, SelectionKey,
    SelectionStatus, SelectionVersion, Task,
};
use ito_ports::store::SelectionRejection;
use rusqlite::{Connection, OptionalExtension, params};

fn optional_version(raw: Option<u64>) -> Result<Option<SelectionVersion>> {
    raw.map(|value| SelectionVersion::new(value).ok_or(StoreError::Corrupt))
        .transpose()
}

pub(crate) fn rebuild(
    db: &Connection,
    task: Task,
    dispatched: ControlVersion,
    verified_cycles: u64,
    pauses: u64,
    resumes: u64,
) -> Result<Task> {
    let owner = task.execution();
    // Only a restart or a retirement with an effective source supplies
    // an initial head without advancing the user's control version.
    let inherited = task.latest_selection();
    let retired_sent = task.needs_full_recheck() && task.last_attempt().is_some();
    let bound = matches!(
        task.creation(),
        ito_domain::Creation::Bound(..)
            | ito_domain::Creation::Quarantined {
                recorded: ito_domain::CreateOutcome::Bound(_),
                ..
            }
    );
    let choices = task
        .control_version()
        .get()
        .checked_sub(dispatched.get())
        .and_then(|n| n.checked_sub(pauses))
        .and_then(|n| n.checked_sub(resumes))
        .and_then(|n| n.checked_sub(u64::from(task.desired() == Desired::Removed)))
        .ok_or(StoreError::Corrupt)?;
    let row = db
        .prepare_cached(
            "SELECT manifest_id,binding_id,selection_version,pending_version,confirmed_version,
                    confirmations,rejections
        FROM selection_heads JOIN content_layouts USING(execution_id)
        WHERE execution_id=?1",
        )?
        .query_row([owner.id.get()], |row| {
            Ok((
                row.get(0)?,
                row.get::<_, Option<u64>>(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get::<_, Option<u64>>(4)?,
                row.get(5)?,
                row.get(6)?,
            ))
        })
        .optional()?;
    let Some((manifest, writer, latest, pending, confirmed, confirmations, rejections)) = row
    else {
        let missing = inherited.is_some() && (bound || retired_sent);
        return if choices == 0 && !missing {
            Ok(task)
        } else {
            Err(StoreError::Corrupt)
        };
    };
    let preselected = super::preselection::preceded_dispatch(db, owner.id)?;
    // A dispatch revision already includes all commands accepted before
    // that send. Count the initial choice again only for the head version.
    let choices = choices
        .checked_add(u64::from(preselected && task.last_attempt().is_some()))
        .ok_or(StoreError::Corrupt)?;
    let Some(writer) = writer else {
        if bound
            || latest != 1
            || pending != Some(1)
            || confirmed.is_some()
            || confirmations != 0
            || rejections != 0
        {
            return Err(StoreError::Corrupt);
        }
        let key = SelectionKey {
            manifest_id: ManifestId::new(manifest).ok_or(StoreError::Corrupt)?,
            selection_version: SelectionVersion::INITIAL,
        };
        if retired_sent && inherited == Some(key) && !preselected && choices == 0 {
            return Ok(task);
        }
        if !preselected || choices != 1 {
            return Err(StoreError::Corrupt);
        }
        return task
            .rebuild_preselection(key)
            .map_err(|_| StoreError::Corrupt);
    };
    let binding_id = BindingId::new(writer).ok_or(StoreError::Corrupt)?;
    if Some(latest) != choices.checked_add(u64::from(inherited.is_some() && !preselected))
        || !task
            .writers()
            .bindings()
            .any(|b| b.id == binding_id && Some(b.attempt.number) == task.last_attempt())
    {
        return Err(StoreError::Corrupt);
    }
    let key = SelectionKey {
        manifest_id: ManifestId::new(manifest).ok_or(StoreError::Corrupt)?,
        selection_version: SelectionVersion::new(latest).ok_or(StoreError::Corrupt)?,
    };
    let history = SelectionHistory::rebuild(
        key,
        optional_version(pending)?,
        optional_version(confirmed)?,
        confirmations,
        rejections,
    )
    .map_err(|_| StoreError::Corrupt)?;
    task.rebuild_selection(history, verified_cycles)
        .map_err(|_| StoreError::Corrupt)
}

pub(crate) fn invalidate(db: &Connection, task: &Task) -> Result<()> {
    // Restoring a pending change also invalidates the previous fallback.
    // Otherwise the next rejection could republish an old observation.
    if let Some(key) = task.confirmed_selection()
        && db.execute(
            "UPDATE selection_heads
             SET pending_version=coalesce(pending_version,confirmed_version),confirmed_version=NULL
             WHERE execution_id=?1 AND confirmed_version=?2",
            [task.execution().id.get(), key.selection_version.get()],
        )? != 1
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(crate) fn confirm(db: &Connection, task: &Task, key: SelectionKey) -> Result<()> {
    if task.selection() != Some(SelectionStatus::Pending(key))
        || db.execute(
            "UPDATE selection_heads SET confirmed_version=?2,pending_version=NULL,
                                        confirmations=confirmations+1
             WHERE execution_id=?1 AND pending_version=?2",
            [task.execution().id.get(), key.selection_version.get()],
        )? != 1
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}

pub(crate) fn reject(
    db: &Connection,
    task: &Task,
    key: SelectionKey,
    reason: SelectionRejection,
) -> Result<()> {
    if task.selection() != Some(SelectionStatus::Pending(key)) {
        return Err(StoreError::Corrupt);
    }
    let execution = task.execution().id.get();
    let rejected = key.selection_version.get();
    let reason = match reason {
        SelectionRejection::NotApplied => "not_applied",
        SelectionRejection::PauseRequired => "pause_required",
        SelectionRejection::PinFailed => "pin_failed",
    };
    // Only the matching terminal delivery can prove a refusal. A pin
    // failure can follow any number of locally retired, unpublished keys.
    let inserted = db.execute(
        "INSERT INTO selection_rejections(execution_id,selection_version,issued_epoch,event_seq,reason,control_id)
         SELECT ?1,?2,m.store_epoch,(SELECT high_water FROM event_cursor WHERE singleton=1),
                ?3,CASE WHEN ?3!='pin_failed' THEN a.control_id END
         FROM content_layouts l JOIN store_meta m ON m.singleton=1
         LEFT JOIN control_actions a ON a.control_id=(
            SELECT max(control_id) FROM control_actions
            WHERE execution_id=?1 AND kind='select' AND selection_version=?2 AND issued_epoch=m.store_epoch)
         WHERE l.execution_id=?1 AND l.manifest_id=?4 AND (
            (?3='pin_failed' AND (a.control_id IS NULL OR a.state='unpublished')) OR
            (?3!='pin_failed' AND a.binding_id=l.binding_id AND a.state=?3))",
        params![execution, rejected, reason, key.manifest_id.get()],
    )?;
    if inserted != 1
        || db.execute(
            "UPDATE selection_heads SET pending_version=NULL,rejections=rejections+1
         WHERE execution_id=?1 AND pending_version=?2",
            [execution, rejected],
        )? != 1
    {
        return Err(StoreError::Corrupt);
    }
    Ok(())
}
