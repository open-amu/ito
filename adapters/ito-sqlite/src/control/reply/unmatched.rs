//! Preserve conflicting observations once, regardless of wire order.

use ito_ports::control::{Outcome, Report};
use rusqlite::{Connection, params};

use super::super::{action, required};
use crate::Result;

pub(super) fn record(db: &Connection, report: &Report) -> Result<()> {
    let action = report.action;
    let binding = action.binding;
    let owner = binding.attempt.execution;
    let (kind, manifest_id, selection_version) = action::kind::encode(action.kind);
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
        kind,
        action.id
    );
    let key = match (manifest_id, selection_version) {
        (Some(manifest_id), Some(selection_version)) => {
            format!("{key}/{manifest_id}/{selection_version}")
        }
        _ => key,
    };
    let key = match action.legacy_stop_attempt {
        Some(attempt) => format!("{key}/legacy/{}", attempt.get()),
        None => key,
    };
    let observation = match &report.outcome {
        Outcome::Unknown => "unknown".to_owned(),
        Outcome::NotApplied => "not_applied".to_owned(),
        Outcome::PauseRequired => "pause_required".to_owned(),
        Outcome::Applied => "applied".to_owned(),
        Outcome::Selected { enabled } => {
            let flags: String = enabled
                .iter()
                .map(|&on| if on { '1' } else { '0' })
                .collect();
            format!("selected:{flags}")
        }
        Outcome::Stopping {
            total,
            offset,
            children,
        } => {
            let mut identities = children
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
            format!("stopping:{total}/{offset}:{}", identities.join(","))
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
