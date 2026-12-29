//! The session supplies facts only. Interpret them for a host without
//! letting tracker failures hide actual progress on an existing route.

use super::*;
use crate::{
    announce::AnnounceResult,
    coordinator::{Parked, Report},
    session::{Hold, Local, Observation, RouteFact},
};
use ito_domain::{Creation, SelectionStatus, Task};
use std::time::Instant;

#[cfg(test)]
mod tests;

pub(super) fn status(task: &Task, report: Report, now: Instant) -> TaskStatus {
    let (status, sampled) = project(task, report, now);
    recent::with_current_traffic(status, sampled, now)
}

pub(super) fn project(task: &Task, report: Report, now: Instant) -> (TaskStatus, Option<Instant>) {
    let mut status = TaskStatus {
        activity: Activity::Starting,
        discovery: Discovery::Off,
        verified: task.progress().map(Into::into),
        traffic: None,
    };
    status.activity = match report {
        Report::Idle => inactive(task),
        Report::Retained(verified) => {
            status.verified = Some(verified);
            inactive(task)
        }
        Report::LostWorker => Activity::Blocked(TaskBlocker::Worker),
        Report::Waiting(cause) => waiting(task, cause),
        Report::Live(hold, route, observation) => {
            if observation.execution != task.execution().id {
                status.activity =
                    local_reason(task, hold).map_or_else(|| inactive(task), Activity::Blocked);
                return (status, None);
            }
            if task.desired() == Desired::Run {
                status.discovery = discovery(route, now);
            }
            status.verified = observation
                .flow
                .as_ref()
                .and_then(|flow| flow.verified(task))
                .or(status.verified);
            let current = observation.flow.as_ref().filter(|flow| flow.current(task));
            status.traffic = current.map(|flow| flow.traffic());
            let sampled = current.map(|flow| flow.at);
            status.activity = live(task, hold, route, observation);
            return (status, sampled);
        }
    };
    (status, None)
}

fn inactive(task: &Task) -> Activity {
    if task.is_released() {
        return Activity::Idle;
    }
    if task.is_frozen() {
        return Activity::Blocked(if task.frozen_after_restore() {
            TaskBlocker::Restore
        } else {
            TaskBlocker::Frozen
        });
    }
    match task.desired() {
        Desired::Removed => Activity::Stopping,
        Desired::Paused => match task.creation() {
            Creation::Ready | Creation::Rejected(..) => Activity::Idle,
            Creation::Dispatching(_)
            | Creation::Uncertain(_)
            | Creation::Bound(..)
            | Creation::Superseded
            | Creation::Quarantined { .. } => Activity::Stopping,
        },
        Desired::Run if task.selection().is_none() => Activity::Blocked(TaskBlocker::Selection),
        Desired::Run
            if task.creation() == Creation::Ready
                && task.completion().is_some_and(Completion::wanted_complete) =>
        {
            Activity::Idle
        }
        Desired::Run => Activity::Starting,
    }
}

fn waiting(task: &Task, cause: Parked) -> Activity {
    Activity::Blocked(match cause {
        Parked::Capacity => return Activity::Waiting(WaitReason::Capacity),
        Parked::Retry | Parked::Recheck { .. } => return Activity::Waiting(WaitReason::Retry),
        Parked::Files => TaskBlocker::Files,
        Parked::Damaged => TaskBlocker::Damaged,
        Parked::Space => TaskBlocker::DiskFull,
        Parked::Survey => TaskBlocker::Restore,
        Parked::Frozen => TaskBlocker::Frozen,
        Parked::NoMetainfo => TaskBlocker::MissingMetainfo,
        Parked::NoSelection => TaskBlocker::Selection,
        Parked::ExitRequired => TaskBlocker::ExitProof,
        Parked::Unavailable => TaskBlocker::Backend,
        Parked::Failed(
            ProfileError::Storage(StoreFailure::Busy | StoreFailure::StalePlan)
            | ProfileError::Driver(ito_libtorrent::DriverError::Pending),
        ) => {
            return Activity::Waiting(WaitReason::Retry);
        }
        Parked::Failed(error) => TaskBlocker::after_failure(task.desired(), error),
    })
}

fn live(task: &Task, hold: Hold, route: RouteFact, observation: Observation) -> Activity {
    if let Some(blocker) = local_reason(task, hold) {
        return Activity::Blocked(blocker);
    }
    match task.desired() {
        Desired::Removed => return Activity::Stopping,
        Desired::Paused => {
            return if !observation.pending && task.writers().all_paused() {
                Activity::Idle
            } else {
                Activity::Stopping
            };
        }
        Desired::Run => {}
    }
    if let Some(checked) = observation.checking {
        return Activity::Checking(checked);
    }
    if !task.rechecking() && task.completion().is_some_and(Completion::wanted_complete) {
        return if observation.sharing {
            Activity::Sharing
        } else {
            Activity::Idle
        };
    }
    if let Some(reason) = network(route) {
        return Activity::Blocked(reason);
    }
    if task.rechecking()
        || task.writers().all_paused()
        || observation.pending
        || !matches!(task.selection(), Some(SelectionStatus::Confirmed(_)))
        || route == RouteFact::Pending
    {
        return Activity::Starting;
    }
    Activity::Transferring
}

pub(crate) fn network(route: RouteFact) -> Option<TaskBlocker> {
    match route {
        RouteFact::Unconfirmed => Some(TaskBlocker::NetworkConfirmation),
        RouteFact::Restricted => Some(TaskBlocker::NetworkConditions),
        RouteFact::Pending | RouteFact::Active(_) => None,
    }
}

fn discovery(route: RouteFact, now: Instant) -> Discovery {
    match route {
        RouteFact::Unconfirmed | RouteFact::Restricted | RouteFact::Pending => Discovery::Off,
        RouteFact::Active(None) => Discovery::Active,
        RouteFact::Active(Some(result)) => match result {
            AnnounceResult::Keys => Discovery::Failed(DiscoveryIssue::Keys),
            AnnounceResult::Trust => Discovery::Failed(DiscoveryIssue::Trust),
            AnnounceResult::Failed => Discovery::Failed(DiscoveryIssue::Site),
            AnnounceResult::Waiting(until) if until > now => {
                Discovery::Waiting(until.duration_since(now))
            }
            AnnounceResult::Waiting(_) => Discovery::Active,
        },
    }
}

fn local_reason(task: &Task, hold: Hold) -> Option<TaskBlocker> {
    if hold.full() {
        return Some(TaskBlocker::DiskFull);
    }
    if matches!(task.creation(), Creation::Uncertain(_))
        && task.writers().bindings().next().is_none()
    {
        return Some(TaskBlocker::ExitProof);
    }
    match hold.local() {
        Local::Files => Some(TaskBlocker::Files),
        Local::Metainfo => Some(TaskBlocker::MetainfoUnconfirmed),
        Local::Announcer => Some(TaskBlocker::Worker),
        Local::Clear if task.desired() == Desired::Run && task.selection().is_none() => {
            Some(TaskBlocker::Selection)
        }
        Local::Clear => None,
    }
}
