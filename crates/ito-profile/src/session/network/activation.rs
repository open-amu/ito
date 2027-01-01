//! A verified grant may cease to be current before the picker starts.
//! Compare the task, policy and owner again before enabling transfer.

use super::*;
use ito_ports::acceptance::Scope;
use ito_runtime::NetworkSnapshot;

impl SessionWorker<'_> {
    pub(super) fn start_route(
        &mut self,
        task: &Task,
        binding: Binding,
        policy: &NetworkSnapshot,
        scope: Option<Scope>,
        effective: NetworkSettings,
    ) -> Result<Option<Review>, ProfileError> {
        let shared = self.shared;
        let version = (policy.policy().network_version(), task.control_version());
        if self.network.started != Some(version) {
            let _edit = shared.exclusive(self.task_id)?;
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
        Ok(Some(Review::Open))
    }
}
