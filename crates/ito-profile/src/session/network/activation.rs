//! A verified grant may cease to be current before the picker starts.
//! Compare the task, policy and owner again before enabling transfer.

use super::*;
use ito_ports::acceptance::Scope;
use ito_runtime::NetworkSnapshot;

impl Route {
    // Sharing can run before the next ordinary network turn. Revalidate a
    // running picker on the new control version only after a fully published
    // readback. A closed or partial preparation already cleared started.
    pub(super) fn continues(
        &self,
        policy: &NetworkSnapshot,
        task: &Task,
        context: NetworkContext,
        actual: NetworkSettings,
    ) -> bool {
        let policy = policy.policy();
        self.started.is_some_and(|started| {
            started.0 == policy.network_version()
                && started.1.get() < task.control_version().get()
                && self.current(started) == Some((Review::Open, context))
                && policy.evaluate(context).limited_by(self.limits).settings() == actual
        })
    }
}

impl SessionWorker<'_> {
    pub(super) fn start_route(
        &mut self,
        task: &Task,
        binding: Binding,
        policy: &NetworkSnapshot,
    ) -> Result<Option<Review>, ProfileError> {
        let shared = self.shared;
        let version = (policy.policy().network_version(), task.control_version());
        if self.network.started != Some(version) {
            let history = shared.store.history();
            let network = Network::new(&*shared.store, history, &shared.scheduler);
            if shared.task(self.task_id)? != *task
                || &network.policy()? != policy
                || shared.store.owner_scope(history, self.task_id)?.is_none()
                || shared.closing.load(Ordering::Acquire)
            {
                self.driver.inhibit_network(binding);
                self.network.invalidate();
                return Ok(None);
            }
            match self.driver.start_transfer(task) {
                Ok(()) => self.network.started = Some(version),
                Err(DriverError::Unauthorized) => return Ok(Some(Review::Restricted)),
                Err(DriverError::Storage(
                    StoreFailure::Unauthorized | StoreFailure::Unavailable,
                )) => {
                    self.hold_files(Some(binding));
                    return Ok(None);
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(Some(Review::Open))
    }

    pub(super) fn discover(
        &mut self,
        task: &Task,
        binding: Binding,
        policy: &NetworkSnapshot,
        scope: Option<Scope>,
        effective: NetworkSettings,
    ) -> Result<(), ProfileError> {
        let shared = self.shared;
        let caps = effective.capabilities();
        if caps.contains(NetworkCapability::Dht)
            && let Some(scope) = scope
        {
            shared.bootstrap(task, policy, scope, self.network.families(caps))?;
        }
        if trackers(caps) {
            match shared.announcers.submit(
                shared,
                self.driver,
                binding,
                policy,
                &self.network.announcements,
            ) {
                Ok(()) | Err(ProfileError::Closed) => {}
                Err(ProfileError::Thread) => self.hold.set(Local::Announcer),
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}
