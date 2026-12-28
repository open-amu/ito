//! A stored policy is never a fresh host confirmation. Always bind a
//! physical observation to the current settings and control version.

#[cfg(test)]
mod tests;

use super::*;
use crate::announce::{AnnounceResult, AnnounceStatus};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RouteFact {
    Unconfirmed,
    Restricted,
    Pending,
    Active(Option<AnnounceResult>),
}
use ito_domain::{
    ControlVersion, NetworkCapabilities, NetworkContext, NetworkSettings, NetworkVersion,
};
use ito_ports::network::NetworkDriver;
use ito_runtime::{Network, NetworkProgress};

#[derive(Default)]
pub(super) struct Route {
    seen: Option<(NetworkVersion, ControlVersion)>,
    // A quota refusal describes the current intent before its route
    // settles. It cannot confirm the route or its announcements.
    blocked: Option<(NetworkVersion, ControlVersion)>,
    // Late announcements cannot update a newer route's observation.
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
        self.blocked = None;
    }

    pub(super) fn fact(&self, shared: &Shared, task: &Task) -> RouteFact {
        let Ok(policy) = shared.network.lock() else {
            return RouteFact::Pending;
        };
        let Some(current) = policy.as_ref().map(|p| p.policy().network_version()) else {
            return RouteFact::Unconfirmed;
        };
        drop(policy);
        self.observed((current, task.control_version()))
    }

    fn observed(&self, current: (NetworkVersion, ControlVersion)) -> RouteFact {
        if self.blocked == Some(current) {
            return RouteFact::Restricted;
        }
        if self.seen != Some(current) {
            return RouteFact::Pending;
        }
        RouteFact::Active(self.announcements.result())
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
            && !self.hold.full()
            && self.transfer != Transfer::WaitingForSpace
            && !self.hold.files();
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
        let route_version = (policy.policy().network_version(), task.control_version());
        let progress = match network.drive(&target, context) {
            Err(WorkerError::Storage(StoreFailure::QuotaExceeded)) => {
                self.network.blocked = Some(route_version);
                return Ok(DriveOutcome::Retry);
            }
            other => other?,
        };
        let closed = progress.settings() == NetworkSettings::CLOSED;
        if closed || !matches!(progress, NetworkProgress::Ready(_)) {
            self.network.started = None;
        }
        let result = match progress {
            NetworkProgress::Pending(_) | NetworkProgress::Restricted(_) => DriveOutcome::Retry,
            NetworkProgress::Prepared(_) => DriveOutcome::More,
            NetworkProgress::Ready(_) | NetworkProgress::Deferred(_) => {
                // A replacement stays paused throughout its recheck. Only the
                // host policy can tell us if a new configuration would help.
                let blocked = closed
                    && (!task.rechecking()
                        || (authorised
                            && policy.policy().evaluate(context).settings()
                                == NetworkSettings::CLOSED));
                self.network.blocked = blocked.then_some(route_version);
                self.network.prepare_announcements(route_version);
                // A sibling can lose proof until the next independent review.
                if action == DriveAction::Network
                    && matches!(progress, NetworkProgress::Ready(_))
                    && !closed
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
                            Err(DriverError::Unauthorized) => {
                                self.network.blocked = Some(route_version);
                            }
                            Err(DriverError::Storage(
                                StoreFailure::Unauthorized | StoreFailure::Unavailable,
                            )) => {
                                self.hold_files(Some(binding));
                                return Ok(DriveOutcome::Retry);
                            }
                            Err(error) => return Err(error.into()),
                        }
                    }
                    if self.network.started == Some(route_version) {
                        match shared.announcers.submit(
                            shared,
                            self.driver,
                            binding,
                            &policy,
                            &self.network.announcements,
                        ) {
                            Ok(()) | Err(ProfileError::Closed) => {}
                            Err(ProfileError::Thread) => self.hold.set(Local::Announcer),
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
