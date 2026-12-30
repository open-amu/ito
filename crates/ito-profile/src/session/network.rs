//! A stored policy is never a fresh host confirmation. Always bind a
//! physical observation to the current settings and control version.

mod budget;
mod review;
#[cfg(test)]
mod tests;

use super::*;
use crate::announce::AnnounceStatus;
use ito_domain::{
    ControlVersion, NetworkCapabilities, NetworkContext, NetworkSettings, NetworkVersion,
};
use ito_ports::network::NetworkDriver;
use ito_runtime::{Network, NetworkProgress};
use review::Review;
pub(crate) use review::RouteFact;

type RouteVersion = (NetworkVersion, ControlVersion);

#[derive(Default)]
pub(super) struct Route {
    review: Option<(RouteVersion, Review)>,
    // Late announcements cannot update a newer route's observation.
    announcements: Arc<AnnounceStatus>,
    started: Option<RouteVersion>,
}

impl Route {
    fn current(&self, route_version: RouteVersion) -> Option<Review> {
        self.review
            .filter(|(observed, _)| *observed == route_version)
            .map(|(_, review)| review)
    }

    fn settled(&self, route_version: RouteVersion) -> bool {
        self.current(route_version).is_some_and(Review::settled)
    }

    fn prepare_announcements(&mut self, route_version: RouteVersion) {
        if !self.settled(route_version) {
            self.announcements = Arc::default();
        }
    }

    pub(super) fn invalidate(&mut self) {
        self.review = None;
        self.started = None;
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

    fn observed(&self, current: RouteVersion) -> RouteFact {
        self.current(current).map_or(RouteFact::Pending, |review| {
            review.fact(&self.announcements)
        })
    }

    pub(super) fn confirmed(&self, shared: &Shared) -> Result<bool, ProfileError> {
        let policy = shared.network.lock().map_err(|_| ProfileError::Thread)?;
        Ok(policy.is_some())
    }

    pub(super) fn changed(&self, shared: &Shared, task: &Task) -> Result<bool, ProfileError> {
        let policy = shared.network.lock().map_err(|_| ProfileError::Thread)?;
        Ok(policy
            .as_ref()
            .is_some_and(|p| !self.settled((p.policy().network_version(), task.control_version()))))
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
        let requested = self.route_context(authorised)?;
        let effective = policy.policy().evaluate(requested).settings();
        let allowed = effective
            .capabilities()
            .supports_route(policy.policy().settings().capabilities());
        let running = target.can_open() && authorised && self.running(task, binding, allowed)?;
        let blocked = if running {
            self.share(binding, requested.driver, policy.policy(), allowed)?
        } else {
            Some(Review::closed(authorised, effective))
        };
        let mut context = requested;
        if blocked.is_some() {
            context.user = NetworkCapabilities::NONE;
        }
        let route_version = (policy.policy().network_version(), task.control_version());
        let progress = match network.drive(&target, context) {
            Err(WorkerError::Storage(StoreFailure::QuotaExceeded)) => {
                self.network.review = Some((route_version, Review::QuotaExceeded));
                return Ok(DriveOutcome::Retry);
            }
            other => other?,
        };
        let closed = progress.settings() == NetworkSettings::CLOSED;
        if closed || !matches!(progress, NetworkProgress::Ready(_)) {
            self.network.started = None;
        }
        let mut review = match progress {
            NetworkProgress::Pending(_) | NetworkProgress::Restricted(_) => {
                return Ok(DriveOutcome::Retry);
            }
            NetworkProgress::Prepared(_) => return Ok(DriveOutcome::More),
            NetworkProgress::Deferred(hold) => Review::deferred(hold),
            NetworkProgress::Ready(_) if closed => {
                if !running {
                    shared.configuring()?.leave(binding, Instant::now());
                }
                blocked.unwrap_or(Review::Restricted)
            }
            NetworkProgress::Ready(_) => Review::Open,
        };
        self.network.prepare_announcements(route_version);
        // A sibling can lose proof until the next independent review.
        if action == DriveAction::Network
            && review == Review::Open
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
                        review = Review::Restricted;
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
        self.network.review = Some((route_version, review));
        match action {
            DriveAction::Restrict => Ok(DriveOutcome::Done),
            DriveAction::Network => Ok(DriveOutcome::After(Duration::from_secs(1))),
            _ => Err(StoreFailure::InvalidPlan.into()),
        }
    }
}
