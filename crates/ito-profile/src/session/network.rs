//! A stored policy is never a fresh host confirmation. Always bind a
//! physical observation to the current settings and control version.

mod activation;
mod budget;
mod discovery;
mod endpoint;
mod listening;
pub(crate) use discovery::trackers;
mod review;
#[cfg(test)]
mod tests;
mod uploads;

use super::*;
use crate::{Listening, announce::AnnounceStatus};
use ito_domain::{
    ControlVersion, NetworkCapabilities, NetworkCapability, NetworkContext, NetworkSettings,
    NetworkVersion,
};
use ito_ports::network::NetworkDriver;
use ito_runtime::{Network, NetworkProgress};
use review::Review;
pub(crate) use review::RouteFact;

type RouteVersion = (NetworkVersion, ControlVersion);

#[derive(Default)]
pub(super) struct Route {
    review: Option<(RouteVersion, Review, NetworkContext)>,
    limits: ito_domain::TaskLimits,
    // Late announcements cannot update a newer route's observation.
    announcements: Arc<AnnounceStatus>,
    started: Option<RouteVersion>,
    endpoint: Option<ito_libtorrent::ListenerConfig>,
    retry_listener: Option<Instant>,
    refused_mapping: Option<ito_libtorrent::ListenerConfig>,
    listening: Listening,
}

impl Route {
    fn record(
        &mut self,
        version: RouteVersion,
        review: Review,
        context: NetworkContext,
        limits: ito_domain::TaskLimits,
    ) {
        self.limits = limits;
        self.review = Some((version, review, context));
    }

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
        self.listening = Listening::Off;
        self.started = None;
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
        let limits = target.limits_for(task.control_version())?;
        // A closed policy may skip endpoint selection entirely. Forget a
        // refused gateway on host opt-out, even in that case. A temporary
        // hold or a changed budget alone must not reopen the same mapping.
        let settings = policy.policy().settings();
        if !settings
            .capabilities()
            .contains(NetworkCapability::PortMapping)
        {
            self.network.refused_mapping = None;
        }
        let scope = shared.store.owner_scope(history, self.task_id)?;
        let owner = scope.is_some() && !shared.closing.load(Ordering::Acquire);
        let mut requested = self.route_context(owner)?;
        let authorised = owner && requested.output_authorized;
        let effective = target.effective(requested).settings();
        let allowed = effective
            .capabilities()
            .supports_route(settings.capabilities());
        let running = target.can_open() && authorised && self.running(task, binding, allowed)?;
        let blocked = if running {
            self.share(binding, requested.driver, policy.policy(), allowed)?
        } else {
            Some(Review::closed(authorised, effective))
        };
        let next = if running && blocked.is_none() {
            self.endpoint(binding, effective)?
        } else {
            self.network.listening = Listening::Off;
            None
        };
        let replacing = running && blocked.is_none() && self.network.endpoint != next;
        if !replacing {
            requested.driver = requested
                .driver
                .intersect(self.driver.route_ceiling(effective));
        }
        let effective = target.effective(requested).settings();
        let mut context = requested;
        if blocked.is_some() || replacing {
            context.user = NetworkCapabilities::NONE;
        }
        let route_version = (policy.policy().network_version(), task.control_version());
        // Keep the edit reservation through readback and picker validation.
        // A required closure must never wait on an unrelated edit.
        let edit = (target.effective(context).settings() != NetworkSettings::CLOSED)
            .then(|| shared.exclusive(self.task_id))
            .transpose()?;
        let progress = match network.drive(&target, context) {
            Err(WorkerError::Storage(StoreFailure::QuotaExceeded)) => {
                self.network
                    .record(route_version, Review::QuotaExceeded, requested, limits);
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
        if replacing {
            drop(edit);
            self.network.invalidate();
            if matches!(progress, NetworkProgress::Ready(NetworkSettings::CLOSED)) {
                return self.replace_endpoint(&policy, task, binding, next);
            }
            return Ok(DriveOutcome::Retry);
        }
        if self.network.listener_review(progress, settings)? {
            self.network.invalidate();
            return Ok(DriveOutcome::More);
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
        let continuing = action == DriveAction::Restrict
            && self.transfer == Transfer::Active
            && self
                .network
                .continues(&policy, task, requested, progress.settings());
        if review == Review::Open
            && authorised
            && task.desired() == Desired::Run
            && task.checkpoint_serial().is_some()
            && (action == DriveAction::Network || continuing)
        {
            let edit = edit.ok_or(StoreFailure::InvalidPlan)?;
            let Some(opened) = self.start_route(task, binding, &policy)? else {
                return Ok(DriveOutcome::Retry);
            };
            review = opened;
            drop(edit);
            if action == DriveAction::Network && review == Review::Open {
                self.discover(task, binding, &policy, scope, effective)?;
            }
        }
        self.network
            .record(route_version, review, requested, limits);
        match action {
            DriveAction::Restrict => Ok(DriveOutcome::Done),
            DriveAction::Network => Ok(DriveOutcome::After(Duration::from_secs(1))),
            _ => Err(StoreFailure::InvalidPlan.into()),
        }
    }
}
