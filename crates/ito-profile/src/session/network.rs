//! A stored policy is never a fresh host confirmation. Always bind a
//! physical observation to the current settings and control version.

mod budget;
mod review;
#[cfg(test)]
mod tests;
mod uploads;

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
    review: Option<(RouteVersion, Review, NetworkContext)>,
    // Late announcements cannot update a newer route's observation.
    announcements: Arc<AnnounceStatus>,
    started: Option<RouteVersion>,
}

impl Route {
    fn current(&self, route_version: RouteVersion) -> Option<(Review, NetworkContext)> {
        self.review
            .filter(|(observed, ..)| *observed == route_version)
            .map(|(_, review, context)| (review, context))
    }

    fn settled(&self, route_version: RouteVersion) -> bool {
        self.current(route_version)
            .is_some_and(|(review, _)| review.settled())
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

    fn fact(&self, shared: &Shared, task: &Task, observation: &mut Observation) -> RouteFact {
        let Ok(policy) = shared.network.lock() else {
            return RouteFact::Pending;
        };
        let Some(current) = policy.clone() else {
            return RouteFact::Unconfirmed;
        };
        drop(policy);
        let policy = current.policy();
        let (fact, context) = self.observed(
            (policy.network_version(), task.control_version()),
            policy.settings().capabilities(),
        );
        observation.network = context.map(|context| policy.evaluate(context));
        fact
    }

    fn observed(
        &self,
        current: RouteVersion,
        requested: NetworkCapabilities,
    ) -> (RouteFact, Option<NetworkContext>) {
        let Some((review, mut context)) = self.current(current) else {
            return (RouteFact::Pending, None);
        };
        if review == Review::Waiting
            && context.output_authorized
            && context.user != NetworkCapabilities::NONE
        {
            return (RouteFact::Pending, None);
        }
        let (source, result) = self.announcements.observation();
        if review == Review::Open && requested.uses_peer_budget() {
            // A route can own a share even without an authenticated
            // tracker. Narrow only the observation, never the grant.
            match source {
                Some(source) => context.source = source,
                None if result.is_none() => return (review.fact(result), None),
                // Keep the policy version with a locked-key report until
                // delivery. A missing key cannot prove a missing source.
                None => {}
            }
        }
        (review.fact(result), Some(context))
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
    pub(super) fn report(&self, task: &Task, pending: bool) -> Report {
        let mut observation = self.observation(task, pending);
        let route = self.network.fact(self.shared, task, &mut observation);
        Report::Live(self.hold, route, observation)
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
        let owner = shared.store.owner_scope(history, self.task_id)?.is_some()
            && !shared.closing.load(Ordering::Acquire);
        let mut requested = self.route_context(owner)?;
        let authorised = owner && requested.output_authorized;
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
                self.network.review = Some((route_version, Review::QuotaExceeded, requested));
                return Ok(DriveOutcome::Retry);
            }
            other => other?,
        };
        let closed = progress.settings() == NetworkSettings::CLOSED;
        if closed || !matches!(progress, NetworkProgress::Ready(_)) {
            self.network.started = None;
            if self.sharing == Some(ito_ports::sharing::SharingReply::Active) {
                self.sharing = None;
            }
        }
        let mut review = match progress {
            NetworkProgress::Pending(_) | NetworkProgress::Restricted(_) => {
                return Ok(DriveOutcome::Retry);
            }
            NetworkProgress::Prepared(_) => return Ok(DriveOutcome::More),
            NetworkProgress::Deferred(hold) => {
                requested.probe = NetworkCapabilities::NONE;
                Review::deferred(hold)
            }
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
            if self.network.started == Some(route_version)
                && effective.capabilities().uses_peer_budget()
            {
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
        self.network.review = Some((route_version, review, requested));
        match action {
            DriveAction::Restrict => Ok(DriveOutcome::Done),
            DriveAction::Network => Ok(DriveOutcome::After(Duration::from_secs(1))),
            _ => Err(StoreFailure::InvalidPlan.into()),
        }
    }
}
