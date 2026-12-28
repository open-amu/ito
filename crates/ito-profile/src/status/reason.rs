//! An invalidated route says nothing about the current network. Report
//! only obstacles that belong to this policy and intent.

use super::*;
use crate::{
    announce::AnnounceResult,
    coordinator::{Parked, Report},
    session::{Local, RouteFact},
};
use ito_domain::{Creation, Task};

#[cfg(test)]
mod tests;

pub(super) fn blocker(task: &Task, report: Report) -> Option<TaskBlocker> {
    match report {
        Report::Idle => None,
        Report::LostWorker => Some(TaskBlocker::Worker),
        Report::Waiting(cause) => Some(match cause {
            Parked::Capacity => TaskBlocker::Capacity,
            Parked::Retry => TaskBlocker::Retry,
            Parked::Files => TaskBlocker::Files,
            Parked::Space => TaskBlocker::DiskFull,
            Parked::Survey => TaskBlocker::Restore,
            Parked::Frozen => TaskBlocker::Frozen,
            Parked::NoMetainfo => TaskBlocker::MissingMetainfo,
            Parked::NoSelection => TaskBlocker::Selection,
            Parked::ExitRequired => TaskBlocker::ExitProof,
            Parked::Unavailable => TaskBlocker::Backend,
            Parked::Failed(error) => TaskBlocker::after_failure(task.desired(), error),
        }),
        Report::Live(hold, route) => {
            let reason = match hold.local() {
                Local::Clear => None,
                Local::Files => Some(TaskBlocker::Files),
                Local::Metainfo => Some(TaskBlocker::MetainfoUnconfirmed),
                Local::Announcer => Some(TaskBlocker::Worker),
            };
            let local = local_reason(task, hold.full(), reason);
            if local.is_some() || task.desired() != Desired::Run {
                return local;
            }
            network(route)
        }
    }
}

pub(crate) fn network(route: RouteFact) -> Option<TaskBlocker> {
    match route {
        RouteFact::Unconfirmed => Some(TaskBlocker::NetworkConfirmation),
        RouteFact::Restricted => Some(TaskBlocker::NetworkConditions),
        RouteFact::Pending => None,
        RouteFact::Active(result) => result.map(|result| match result {
            AnnounceResult::Keys => TaskBlocker::Keys,
            AnnounceResult::Trust => TaskBlocker::TrackerTrust,
            AnnounceResult::Failed => TaskBlocker::Tracker,
            AnnounceResult::Waiting => TaskBlocker::TrackerInterval,
        }),
    }
}

fn local_reason(task: &Task, full: bool, blocker: Option<TaskBlocker>) -> Option<TaskBlocker> {
    if full {
        return Some(TaskBlocker::DiskFull);
    }
    // The dispatch grant survived but inventory has no writer to
    // address. Keep inspecting it. A policy change cannot prove exit.
    if matches!(task.creation(), Creation::Uncertain(_))
        && task.writers().bindings().next().is_none()
    {
        return Some(TaskBlocker::ExitProof);
    }
    match task.desired() {
        Desired::Removed => Some(TaskBlocker::Retry),
        Desired::Paused => blocker.filter(|reason| {
            matches!(
                reason,
                TaskBlocker::Files | TaskBlocker::MetainfoUnconfirmed
            )
        }),
        Desired::Run => {
            blocker.or_else(|| task.selection().is_none().then_some(TaskBlocker::Selection))
        }
    }
}
