//! A durable sharing policy can outlive a route. Only a freshly started
//! transfer may ask for a send grant, and withdrawal needs no route.

use super::*;
use crate::session::observation::Peers;
use ito_domain::SharingPolicy;
use ito_ports::sharing::{SharingDriver, SharingReply};
use ito_runtime::PickerSample;

impl SessionWorker<'_> {
    pub(in crate::session) fn uploads(
        &mut self,
        task: &Task,
        binding: Binding,
    ) -> Result<(PickerSample, Option<Peers>), ProfileError> {
        self.sharing = None;
        let shared = self.shared;
        let history = shared.store.history();
        let driver = self.driver;
        let inhibit = |_: &ProfileError| {
            // A failed observation cannot undo an earlier grant or
            // settle an ambiguous commit.
            let _ = driver.inhibit_sharing(history, binding);
        };
        let policy = self
            .checkpoints
            .sharing_policy(binding)
            .map_err(ProfileError::from)
            .inspect_err(inhibit)?;
        // A disabled writer never needs a new seal just to report that
        // its gate is closed. Still check for a previous physical grant.
        if policy == SharingPolicy::Disabled {
            let peers = self
                .read_uploads(task, binding, false)
                .inspect_err(inhibit)?;
            let sample = self.checkpoints.record_completion(binding)?;
            return Ok((sample, peers));
        }
        let _edit = shared.exclusive(self.task_id)?;
        if shared.task(self.task_id)? != *task {
            return Err(StoreFailure::StalePlan.into());
        }
        let (sample, active) = self
            .reconcile(task, binding, &policy)
            .inspect_err(inhibit)?;
        let peers = self
            .read_uploads(task, binding, active)
            .inspect_err(inhibit)?;
        Ok((sample, peers))
    }

    fn reconcile(
        &self,
        task: &Task,
        binding: Binding,
        policy: &SharingPolicy,
    ) -> Result<(PickerSample, bool), ProfileError> {
        let history = self.shared.store.history();
        if !self.upload_route(task)? {
            self.driver.inhibit_sharing(history, binding)?;
            return Ok((self.checkpoints.record_completion(binding)?, false));
        }
        let mut reply = self.checkpoints.drive_sharing(binding)?;
        let mut sample = self.checkpoints.record_completion(binding)?;
        // Completion or a threshold can arrive between the grant and
        // the next sample. Close now and seal the new decision separately.
        if reply == SharingReply::Active
            && !sample.needs_recheck
            && !policy.permits_totals(sample.totals, sample.progress.completion())
        {
            self.driver.inhibit_sharing(history, binding)?;
            if self.upload_route(task)? {
                reply = self.checkpoints.drive_sharing(binding)?;
                sample = self.checkpoints.record_completion(binding)?;
            } else {
                return Ok((sample, false));
            }
        }
        let active = reply == SharingReply::Active
            && !sample.needs_recheck
            && policy.permits_totals(sample.totals, sample.progress.completion())
            && self.upload_route(task)?;
        if reply == SharingReply::Active && !active {
            self.driver.inhibit_sharing(history, binding)?;
        }
        Ok((sample, active))
    }

    fn upload_route(&self, task: &Task) -> Result<bool, ProfileError> {
        let shared = self.shared;
        let Some(started) = self.network.started else {
            return Ok(false);
        };
        if !matches!(self.network.current(started), Some((Review::Open, _)))
            || self.transfer != Transfer::Active
            || self.hold.full()
            || self.hold.files()
        {
            return Ok(false);
        }
        let Some(policy) = shared
            .network
            .lock()
            .map_err(|_| ProfileError::Thread)?
            .clone()
        else {
            return Ok(false);
        };
        let history = shared.store.history();
        Ok(
            started == (policy.policy().network_version(), task.control_version())
                && Network::new(&*shared.store, history, &shared.scheduler).policy()? == policy
                && shared.store.owner_scope(history, self.task_id)?.is_some()
                && !shared.closing.load(Ordering::Acquire),
        )
    }

    fn read_uploads(
        &mut self,
        task: &Task,
        binding: Binding,
        active: bool,
    ) -> Result<Option<Peers>, ProfileError> {
        let status = match self.driver.swarm(binding) {
            Ok(status) => status,
            // Like the driver's inspect_upload, a picker without the
            // native transfer extension has no upload gate.
            Err(DriverError::Invalid) if !active => {
                self.sharing = Some(SharingReply::Stopped);
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        self.sharing = Some(if status.upload_enabled && active {
            SharingReply::Active
        } else if status.upload_enabled {
            self.driver
                .inhibit_sharing(self.shared.store.history(), binding)?;
            SharingReply::Pending
        } else if status.upload_pending != 0 {
            SharingReply::Pending
        } else {
            SharingReply::Stopped
        });
        Ok(Some(self.network.peers(task, status)))
    }
}
