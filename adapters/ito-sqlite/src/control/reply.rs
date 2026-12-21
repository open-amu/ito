//! Correlate a reply with its durable delivery before changing any state.
//! A delayed reply can resolve its original call, never another one.

mod unmatched;

use ito_ports::{
    control::{Action, ActionKind, Outcome, Progress, Report},
    store::History,
};
use rusqlite::Connection;

use super::{
    action::{self, Delivery},
    children::Page,
    stop, target,
};
use crate::{Result, StoreError, commit, projection, selection};

pub(super) fn apply(
    db: &Connection,
    history: History,
    expected: Option<Action>,
    report: &Report,
) -> Result<Option<Progress>> {
    // Only a fresh lookup of the original action may cross a backup boundary.
    let action = report.action;
    let correlated = match expected {
        Some(issued) => issued == action && issued.history.profile == history.profile,
        None => action.history == history && action.legacy_stop_attempt.is_none(),
    };
    if correlated
        && let Some(delivery) = action::lookup(db, action)?
        && let Some(progress) = resolve(db, report, delivery)?
    {
        return Ok(Some(progress));
    }
    // A bad synchronous response still ends the sender's exclusive right to
    // call the driver. Move that action to lookup without touching the alien one.
    if let Some(issued) = expected
        && issued.history == history
        && let Some(delivery) = action::lookup(db, issued)?
    {
        delivery.uncertain(db, issued)?;
    }
    unmatched::record(db, report)?;
    Ok(None)
}

fn resolve(db: &Connection, report: &Report, delivery: Delivery) -> Result<Option<Progress>> {
    let action = report.action;
    // An inspection can lose the race to a complete survey or to a stop
    // grant. Its original key no longer decides the selection's outcome.
    if delivery.superseded || delivery.state == "interrupted" {
        return Ok(Some(Progress::Idle));
    }
    // Verify against the immutable selection authorized for this action,
    // even on replay after another selection was requested or confirmed.
    let choice;
    let readback = if let Outcome::Selected { enabled } = &report.outcome {
        let ActionKind::Select(key) = action.kind else {
            return Ok(None);
        };
        (choice, _, _) = selection::files(db, action.binding, key)?;
        let Ok(confirmed) = choice.confirm(choice.manifest(), key.selection_version, enabled)
        else {
            return Ok(None);
        };
        Some(confirmed)
    } else {
        None
    };
    let (awaiting, terminal) = match delivery.state.as_str() {
        "dispatching" | "uncertain" => (true, None),
        "stopping" => (false, None),
        "unpublished" => return Ok(None),
        "not_applied" => (false, Some(Progress::NotApplied)),
        "pause_required" => (false, Some(Progress::PauseRequired)),
        "applied" => (false, Some(Progress::Applied)),
        "drained" => (false, Some(Progress::Drained)),
        _ => return Err(StoreError::Corrupt),
    };
    if let Some(progress) = terminal {
        return match (&report.outcome, progress) {
            (Outcome::Unknown, _)
            | (Outcome::NotApplied, Progress::NotApplied)
            | (Outcome::PauseRequired, Progress::PauseRequired)
            | (Outcome::Selected { .. }, Progress::Applied)
            | (Outcome::Applied, Progress::Applied | Progress::Drained) => Ok(terminal),
            (Outcome::Stopping { .. }, Progress::Drained) => {
                match Page::verify(db, report, &delivery)? {
                    Some(page) if page.progress(db)? == Progress::Drained => Ok(terminal),
                    Some(_) => Err(StoreError::Corrupt),
                    None => Ok(None),
                }
            }
            _ => Ok(None),
        };
    }
    let (task, retired) = target(db, action.binding)?;
    if retired
        || !projection::claim(db, task.download().output)?.permits_control(&task, action.binding)
    {
        return Err(StoreError::Corrupt);
    }
    let progress = match &report.outcome {
        Outcome::Unknown => {
            delivery.uncertain(db, action)?;
            if awaiting {
                Progress::Uncertain
            } else {
                Progress::Stopping
            }
        }
        Outcome::PauseRequired if awaiting => {
            let ActionKind::Select(key) = action.kind else {
                return Ok(None);
            };
            delivery.set_state(db, action, "pause_required", None)?;
            commit::selection_not_applied(
                db,
                &task,
                action.binding,
                key,
                ito_ports::store::SelectionRejection::PauseRequired,
            )?;
            Progress::PauseRequired
        }
        Outcome::NotApplied if awaiting => {
            delivery.not_applied(db, action)?;
            if let ActionKind::Select(key) = action.kind {
                commit::selection_not_applied(
                    db,
                    &task,
                    action.binding,
                    key,
                    ito_ports::store::SelectionRejection::NotApplied,
                )?;
            }
            Progress::NotApplied
        }
        Outcome::Selected { .. } if awaiting => {
            let Some(confirmed) = readback else {
                return Ok(None);
            };
            commit::selection_reply(db, &task, action.binding, &confirmed)?;
            delivery.set_state(db, action, "applied", None)?;
            Progress::Applied
        }
        Outcome::Applied => match action.kind {
            ActionKind::Select(_) => {
                // Acceptance without readback only permits another lookup.
                delivery.uncertain(db, action)?;
                Progress::Uncertain
            }
            ActionKind::Pause | ActionKind::Resume => {
                delivery.set_state(db, action, "applied", None)?;
                commit::control_reply(db, &task, action.binding, action.kind == ActionKind::Pause)?;
                Progress::Applied
            }
            ActionKind::Stop => {
                if awaiting {
                    stop::resolve(
                        db,
                        action.binding,
                        delivery.stop_attempt.ok_or(StoreError::Corrupt)?,
                        true,
                    )?;
                    delivery.set_state(db, action, "stopping", None)?;
                }
                Progress::Stopping
            }
        },
        Outcome::Stopping { .. } if action.kind == ActionKind::Stop => {
            let Some(page) = Page::verify(db, report, &delivery)? else {
                return Ok(None);
            };
            if awaiting {
                stop::resolve(
                    db,
                    action.binding,
                    delivery.stop_attempt.ok_or(StoreError::Corrupt)?,
                    true,
                )?;
            }
            page.save(db, &delivery)?
        }
        _ => return Ok(None),
    };
    Ok(Some(progress))
}
