//! An invalidated route says nothing about the current network. Report
//! only obstacles that belong to this policy and intent.

use super::*;

impl SessionWorker<'_> {
    pub(in crate::session) fn reason(&self, task: &Task) -> Option<TaskBlocker> {
        if self.full.is_some() {
            return Some(TaskBlocker::DiskFull);
        }
        if task.desired() == Desired::Removed {
            return Some(TaskBlocker::Retry);
        }
        if task.desired() == Desired::Paused {
            return self.blocker.filter(|reason| {
                matches!(
                    reason,
                    TaskBlocker::Files | TaskBlocker::MetainfoUnconfirmed
                )
            });
        }
        if let Some(blocker) = self.blocker {
            return Some(blocker);
        }
        if task.selection().is_none() {
            return Some(TaskBlocker::Selection);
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
