//! The session supplies facts only. Interpret them for a host without
//! letting tracker failures hide actual progress on an existing route.

use super::*;
use crate::{
    CreationStage, Projection,
    announce::AnnounceResult,
    coordinator::{Parked, Report},
    session::{Hold, Local, Observation, RouteFact},
};
use ito_domain::{Creation, SelectionStatus, Task};
use std::time::Instant;

mod recorded;
#[cfg(test)]
mod tests;
use recorded::{resting, waiting};

pub(super) fn status(task: &Task, report: Report, now: Instant) -> TaskStatus {
    let mut status = TaskStatus {
        activity: Activity::Starting,
        network: None,
        listening: Listening::Off,
        discovery: Discovery::Off,
        authenticating: false,
        sampled: None,
        pex: false,
        families: None,
        verified: report
            .sample(task)
            .map(|sample| sample.progress)
            .or_else(|| task.progress())
            .map(Into::into),
        traffic: None,
        sharing: SharingView {
            totals: report.sample(task).map(|sample| sample.totals),
            ..SharingView::default()
        },
    };
    status.activity = match report {
        Report::Idle | Report::Retained(_) => inactive(task),
        Report::Checking(checked) => {
            if task.recheck_requested() && task.direct_playback().is_some() {
                Activity::Checking(checked)
            } else {
                inactive(task)
            }
        }
        Report::LostWorker => Activity::Blocked(TaskBlocker::Worker),
        Report::Waiting(cause) => waiting(task.desired(), cause),
        Report::Live(hold, route, observation) => {
            if observation.execution != task.execution().id {
                status.activity =
                    local_reason(task, hold).map_or_else(|| inactive(task), Activity::Blocked);
                return status;
            }
            if task.desired() == Desired::Run
                && task.confirmed_selection().is_some()
                && !task.rechecking()
            {
                status.network = observation.network;
                if status.network.is_some() {
                    status.listening = observation.listening;
                    status.families = observation.families;
                }
                if status
                    .network
                    .is_some_and(|review| review.settings().capabilities().uses_peer_budget())
                    || matches!(route, RouteFact::Active(Some(_)))
                {
                    status.authenticating = matches!(
                        route,
                        RouteFact::Active(Some(AnnounceResult::Authenticating))
                    );
                    status.discovery = if let Some(review) = status.network
                        && (status.authenticating
                            || (route == RouteFact::Active(None)
                                && !crate::session::trackers(review.settings().capabilities())))
                    {
                        discovery::waiting(review)
                    } else {
                        discovery(route, now)
                    };
                }
            }
            let current = observation.flow.as_ref().filter(|flow| flow.current(task));
            status.traffic = current.map(|flow| flow.traffic());
            if observation.sharing && current.is_some() && status.sharing.totals.is_some() {
                status.sharing.state = UploadState::Active;
            }
            status.sampled = current.map(|flow| flow.at);
            status.pex = current
                .zip(status.network)
                .is_some_and(|(flow, review)| flow.negotiated(review));
            status.activity = live(task, hold, route, observation);
            recent::expire(&mut status, now);
            return status;
        }
    };
    status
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
    if task.recheck_requested() {
        return Activity::Starting;
    }
    resting(
        task.desired(),
        task.creation().into(),
        task.selection(),
        task.completion(),
    )
}

fn live(task: &Task, hold: Hold, route: RouteFact, observation: Observation) -> Activity {
    if let Some(blocker) = local_reason(task, hold) {
        return Activity::Blocked(blocker);
    }
    if task.recheck_requested()
        && let Some(checked) = observation.checking
    {
        return Activity::Checking(checked);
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
            AnnounceResult::Authenticating => Discovery::Waiting(std::time::Duration::ZERO),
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
