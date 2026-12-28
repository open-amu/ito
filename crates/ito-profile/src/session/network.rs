//! A stored policy is never a fresh host confirmation. Always bind a
//! physical observation to the current settings and control version.

#[cfg(test)]
mod tests;

use super::*;
use crate::announce::AnnounceStatus;
use ito_domain::{
    ControlVersion, NetworkCapabilities, NetworkContext, NetworkSettings, NetworkVersion,
};
use ito_ports::network::NetworkDriver;
use ito_runtime::{Network, NetworkProgress};

#[derive(Default)]
pub(super) struct Route {
    seen: Option<(NetworkVersion, ControlVersion)>,
    held: bool,
    // A worker may return late. A changed route gets a fresh observation, and
    // the session remains the only author of the task's progress report.
    announcements: Arc<AnnounceStatus>,
    started: Option<(NetworkVersion, ControlVersion)>,
}

impl Route {
    fn prepare_announcements(&mut self, route_version: (NetworkVersion, ControlVersion)) {
        if self.seen != Some(route_version) {
            self.announcements = Arc::default();
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.seen = None;
        self.started = None;
        self.held = true;
    }

    pub(super) fn confirmed(&self, shared: &Shared) -> Result<bool, ProfileError> {
        Ok(shared
            .network
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .is_some())
    }

    pub(super) fn changed(&self, shared: &Shared, task: &Task) -> Result<bool, ProfileError> {
        Ok(shared
            .network
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .as_ref()
            .is_some_and(|p| {
                self.seen != Some((p.policy().network_version(), task.control_version()))
            }))
    }
}

impl SessionWorker<'_> {
    pub(super) fn reason(&self, task: &Task) -> Option<TaskBlocker> {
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
        if !self.network.confirmed(self.shared).unwrap_or(false) {
            return Some(TaskBlocker::NetworkConfirmation);
        }
        if self.network.held {
            return Some(TaskBlocker::NetworkConditions);
        }
        let blocker = self.network.announcements.blocker()?;
        (self.network.changed(self.shared, task) == Ok(false)).then_some(blocker)
    }

    pub(super) fn network_turn(
        &mut self,
        task: &Task,
        binding: Binding,
        action: DriveAction,
    ) -> Result<DriveOutcome, ProfileError> {
        let shared = self.shared;
        let policy = shared
            .network
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .clone()
            .ok_or(StoreFailure::StalePlan)?;
        let history = shared.store.history();
        let network =
            Network::new(&*shared.store, history, &shared.scheduler).with_drivers(&**self.driver);
        let target = network.prepare(&policy, binding)?;
        let authorised = shared.store.owner_scope(history, self.task_id)?.is_some()
            && !shared.closing.load(Ordering::Acquire)
            && self.full.is_none()
            && self.blocker != Some(TaskBlocker::Files);
        let caps = self
            .driver
            .network_capabilities()
            .ok_or(DriverError::Invalid)?;
        let context = NetworkContext {
            build: caps,
            driver: caps,
            probe: caps,
            source: caps,
            privacy: self.privacy,
            output_authorized: true,
            user: if authorised {
                caps
            } else {
                NetworkCapabilities::NONE
            },
        };
        let progress = match network.drive(&target, context) {
            Err(WorkerError::Storage(StoreFailure::QuotaExceeded)) => {
                self.network.held = true;
                return Ok(DriveOutcome::Retry);
            }
            other => other?,
        };
        self.network.held = progress.settings() == NetworkSettings::CLOSED;
        if self.network.held || !matches!(progress, NetworkProgress::Ready(_)) {
            self.network.started = None;
        }
        let result = match progress {
            NetworkProgress::Pending(_) | NetworkProgress::Restricted(_) => DriveOutcome::Retry,
            NetworkProgress::Prepared(_) => DriveOutcome::More,
            NetworkProgress::Ready(_) | NetworkProgress::Deferred(_) => {
                let route_version = (policy.policy().network_version(), task.control_version());
                self.network.prepare_announcements(route_version);
                // While the frontier is changing, a sibling can still lose
                // proof. Use the next independent review for discovery.
                if action == DriveAction::Network
                    && matches!(progress, NetworkProgress::Ready(_))
                    && !self.network.held
                    && authorised
                    && task.desired() == Desired::Run
                    && task.checkpoint_serial().is_some()
                {
                    // Outbound TCP alone need not allow discovery.
                    if self.network.started != Some(route_version) {
                        let _edit = shared.exclusive(self.task_id)?;
                        if shared.task(self.task_id)? != *task
                            || network.policy()? != policy
                            || shared.store.owner_scope(history, self.task_id)?.is_none()
                            || shared.closing.load(Ordering::Acquire)
                        {
                            self.driver.inhibit_network(binding);
                            self.network.invalidate();
                            return Ok(DriveOutcome::Retry);
                        }
                        match self.driver.start_transfer(task) {
                            Ok(()) => self.network.started = Some(route_version),
                            Err(DriverError::Unauthorized) => self.network.held = true,
                            Err(DriverError::Storage(StoreFailure::Unauthorized)) => {
                                self.hold_files(Some(binding));
                                return Ok(DriveOutcome::Retry);
                            }
                            Err(error) => return Err(error.into()),
                        }
                    }
                    if !self.network.held {
                        match shared.announcers.submit(
                            shared,
                            self.driver,
                            binding,
                            &policy,
                            &self.network.announcements,
                        ) {
                            Ok(()) | Err(ProfileError::Closed) => {}
                            Err(ProfileError::Thread) => self.blocker = Some(TaskBlocker::Worker),
                            Err(error) => return Err(error),
                        }
                    }
                }
                self.network.seen = Some(route_version);
                match action {
                    DriveAction::Restrict => DriveOutcome::Done,
                    DriveAction::Network => DriveOutcome::After(Duration::from_secs(1)),
                    _ => return Err(StoreFailure::InvalidPlan.into()),
                }
            }
        };
        Ok(result)
    }
}
