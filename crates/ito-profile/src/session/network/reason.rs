//! An invalidated route says nothing about the current network. Report
//! only obstacles that belong to this policy and intent.

use super::*;

#[cfg(test)]
mod tests;

impl SessionWorker<'_> {
    pub(in crate::session) fn reason(&self, task: &Task) -> Option<TaskBlocker> {
        let local = local_reason(task, self.full.is_some(), self.blocker);
        if local.is_some() || task.desired() != Desired::Run {
            return local;
        }
        let current = self
            .shared
            .network
            .lock()
            .ok()?
            .as_ref()
            .map(|p| p.policy().network_version());
        let Some(version) = current else {
            return Some(TaskBlocker::NetworkConfirmation);
        };
        self.network.blocker((version, task.control_version()))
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
