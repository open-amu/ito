//! Correlate a reply with its durable delivery before changing any state.
//! A delayed reply can resolve its original call, never another one.

use ito_ports::{
    lifecycle::{Action, ActionKind, Outcome, Progress, Report},
    service::History,
    store::CommitPlan,
};
use rusqlite::{Connection, params};

use super::{
    action::{self, Delivery},
    children, required, stop, target,
};
use crate::{Result, StoreError, commit, projection};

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
    quarantine(db, report)?;
    Ok(None)
}

fn resolve(db: &Connection, report: &Report, delivery: Delivery) -> Result<Option<Progress>> {
    let action = report.action;
    // An inspection may have started before a newer complete survey.
    if delivery.superseded {
        return Ok(Some(Progress::Idle));
    }
    let (awaiting, terminal) = match delivery.state.as_str() {
        "dispatching" | "uncertain" => (true, None),
        "stopping" => (false, None),
        "not_applied" => (false, Some(Progress::NotApplied)),
        "applied" => (false, Some(Progress::Applied)),
        "drained" => (false, Some(Progress::Drained)),
        _ => return Err(StoreError::Corrupt),
    };
    if let Some(progress) = terminal {
        return match (&report.outcome, progress) {
            (Outcome::Unknown, _)
            | (Outcome::NotApplied, Progress::NotApplied)
            | (Outcome::Applied, Progress::Applied | Progress::Drained) => Ok(terminal),
            (Outcome::Stopping(list), Progress::Drained)
                if children::matches(db, action, delivery.child_count, list)? =>
            {
                Ok(terminal)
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
        Outcome::NotApplied if awaiting => {
            if let Some(attempt) = delivery.stop_attempt {
                stop::resolve(db, action.binding, attempt, false)?;
            }
            delivery.set_state(db, action, "not_applied", None)?;
            Progress::NotApplied
        }
        Outcome::Applied if action.kind != ActionKind::Stop => {
            let plan =
                CommitPlan::observed_pause(&task, action.binding, action.kind == ActionKind::Pause)
                    .map_err(|_| StoreError::Corrupt)?;
            delivery.set_state(db, action, "applied", None)?;
            commit::observe(db, &plan)?;
            Progress::Applied
        }
        Outcome::Applied => {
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
        Outcome::Stopping(list) if action.kind == ActionKind::Stop => {
            if !children::matches(db, action, delivery.child_count, list)? {
                return Ok(None);
            }
            if awaiting {
                stop::resolve(
                    db,
                    action.binding,
                    delivery.stop_attempt.ok_or(StoreError::Corrupt)?,
                    true,
                )?;
            }
            let drained = children::save(db, action, list)?;
            let state = if drained { "drained" } else { "stopping" };
            delivery.set_state(db, action, state, Some(list.len()))?;
            if drained {
                Progress::Drained
            } else {
                Progress::Stopping
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(progress))
}

fn quarantine(db: &Connection, report: &Report) -> Result<()> {
    let action = report.action;
    let binding = action.binding;
    let owner = binding.attempt.execution;
    let key = format!(
        "{}/{}/{}/{}/{}/{}/{}/{}/{}/{}/{}",
        action.history.profile.get(),
        action.history.epoch.get(),
        owner.task.get(),
        owner.id.get(),
        owner.generation.get(),
        owner.session.instance.get(),
        owner.session.epoch.get(),
        binding.attempt.number.get(),
        binding.id.get(),
        action::kind_name(action.kind),
        action.id
    );
    let key = match action.legacy_stop_attempt {
        Some(attempt) => format!("{key}/legacy/{}", attempt.get()),
        None => key,
    };
    let observation = match &report.outcome {
        Outcome::Unknown => "unknown".to_owned(),
        Outcome::NotApplied => "not_applied".to_owned(),
        Outcome::Applied => "applied".to_owned(),
        Outcome::Stopping(list) => {
            let mut identities = list
                .iter()
                .map(|c| {
                    format!(
                        "{}/{}/{}/{}/{}",
                        c.lifetime.get(),
                        c.native,
                        c.stopped,
                        c.closed,
                        c.detached
                    )
                })
                .collect::<Vec<_>>();
            identities.sort_unstable();
            format!("stopping:{}", identities.join(","))
        }
    };
    let key = params![key, observation];
    let count = db.execute(
        "INSERT INTO unmatched_controls VALUES (?1,?2) ON CONFLICT DO NOTHING",
        key,
    )?;
    if count == 0
        && db
            .prepare_cached(
                "SELECT 1 FROM unmatched_controls WHERE action_key=?1 AND observation=?2",
            )?
            .exists(key)?
    {
        return Ok(());
    }
    required(count)
}
