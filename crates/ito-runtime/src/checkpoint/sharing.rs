//! Only a committed setting may reach the driver. Its final readback belongs
//! to that writer and control version, never to a replacement or reselection.

mod turn;
use turn::After;

use super::{
    Binding, CheckpointDriver, Checkpoints, DriverResolver, DriverSession, Selection, StoreFailure,
    Task, WorkerError, Write, sample_capture,
};
use ito_domain::{Desired, SharingPolicy, SharingStats};
use ito_engine::{
    checkpoint::completion,
    sharing::{plan_configure_sharing, plan_sharing},
};
use ito_ports::{
    checkpoint::{Capture, Checkpoint},
    sharing::{SharingAction, SharingDirective, SharingDriver, SharingReply, SharingStore},
};

impl<S: SharingStore, R: DriverResolver<Driver: SharingDriver> + ?Sized> Checkpoints<'_, S, R> {
    /// Read the durable policy for the current host history. This is not
    /// evidence of an active sender. Backup activation defaults to disabled.
    pub fn sharing_policy(&self, binding: Binding) -> Result<SharingPolicy, WorkerError> {
        let task = self.task(binding.attempt.execution.task)?;
        let _workspace = self.selection(&task, binding, false)?;
        Ok(self.store.sharing_status(self.history, &task)?.policy)
    }

    /// Change the authorized host policy. Immediately drive the setting with
    /// [Self::drive_sharing], including for manual stop. Resolve an ambiguous
    /// commit by reading the policy. A changed policy first closes local
    /// uploads. A failure to close requires inspection even after commit.
    /// Host configuration is not a user command.
    pub fn configure_sharing(
        &self,
        binding: Binding,
        policy: SharingPolicy,
    ) -> Result<Checkpoint, WorkerError> {
        self.sharing_turn(binding, |driver, task, choice| {
            let status = self.store.sharing_status(self.history, &task)?;
            if status.policy == policy
                && let Some(saved) = self.compatible(driver, &task)?
                && task.checkpoint_serial() == Some(saved.serial())
            {
                // Retry local closure after a previously ambiguous edit.
                // An existing active grant must survive a no-op setter.
                return Ok(if status.latest.is_none() {
                    After::Inhibit(saved)
                } else {
                    After::Observed(saved)
                });
            }
            let (actual, stats) = self.fenced(driver, &task, binding, &choice)?;
            let plan = plan_configure_sharing(&task, choice, actual, stats, policy)?;
            let Write::Sharing(snapshot, _) = plan.write() else {
                return Err(StoreFailure::InvalidPlan.into());
            };
            let saved = snapshot.as_ref().clone();
            self.store.save_sharing(self.history, plan)?;
            Ok(After::Inhibit(saved))
        })
    }

    /// Poll on progress, after policy or intent changes and on a host timer.
    /// A lost reply only permits inspection. A proven inactive sender may
    /// receive a fresh grant if current policy and ownership still allow it.
    /// Keep periodic checkpoints running to persist the latest meters. If a
    /// driver cannot supply a current observation, do not infer a stop. Use
    /// the host pause or shutdown path until its state can be verified.
    pub fn drive_sharing(&self, binding: Binding) -> Result<SharingReply, WorkerError> {
        self.sharing_turn(binding, |driver, task, choice| {
            let status = self.store.sharing_status(self.history, &task)?;
            if let Some(previous) = status.latest
                && let Some(reply) =
                    self.inspect_setting(driver, &task, &choice, &status.policy, previous)?
            {
                self.unchanged(&task)?;
                return Ok(After::Observed(reply));
            }
            let (actual, stats) = self.fenced(driver, &task, binding, &choice)?;
            let plan = plan_sharing(self.history, &task, choice, actual, stats, status.policy)?;
            let Write::Sharing(_, SharingDirective::Authorize(_, action)) = plan.write() else {
                return Err(StoreFailure::InvalidPlan.into());
            };
            let action = *action;
            let granted = plan.next().clone();
            self.store.save_sharing(self.history, plan)?;
            self.unchanged(&granted)?;
            let result = driver.share(action)?;
            self.unchanged(&granted)?;
            checked(action, result).map(After::Observed)
        })
    }

    fn unchanged(&self, expected: &Task) -> Result<(), WorkerError> {
        if self.task(expected.execution().task)? != *expected {
            return Err(StoreFailure::StalePlan.into());
        }
        Ok(())
    }

    fn inspect_setting(
        &self,
        driver: &R::Driver,
        task: &Task,
        choice: &Selection,
        policy: &SharingPolicy,
        previous: SharingAction,
    ) -> Result<Option<SharingReply>, WorkerError> {
        let binding = previous.binding();
        if previous.history() != self.history
            || previous.selection() != choice.key()
            || !task.writers().contains(binding)
        {
            return Err(StoreFailure::StalePlan.into());
        }
        let actual = driver.capture(self.history, binding, choice, false)?;
        let stats = self.account(driver, task, binding, &actual)?;
        let current = completion(task, binding, choice, &actual)?;
        let enabled = policy.enabled(task, binding, &stats, current, actual.needs_recheck);
        if enabled != previous.enabled() || actual.needs_recheck != previous.needs_recheck() {
            return Ok(None);
        }
        // A durable grant might never have reached the driver. A proven
        // mismatch needs a fresh serial, never a replay of this send right.
        match driver.inspect_sharing(previous)? {
            SharingReply::Active if !enabled => Ok(None),
            SharingReply::Stopped if enabled => Ok(None),
            reply @ (SharingReply::Active | SharingReply::Stopped | SharingReply::Pending) => {
                Ok(Some(reply))
            }
        }
    }

    fn fenced(
        &self,
        driver: &R::Driver,
        task: &Task,
        binding: Binding,
        choice: &Selection,
    ) -> Result<(Capture, SharingStats), WorkerError> {
        let actual = match task.desired() {
            Desired::Run => driver.capture_running(self.history, binding, choice)?,
            Desired::Paused => driver.capture(self.history, binding, choice, true)?,
            Desired::Removed => return Err(StoreFailure::StalePlan.into()),
        };
        let stats = self.account(driver, task, binding, &actual)?;
        Ok((actual, stats))
    }

    fn account(
        &self,
        driver: &R::Driver,
        task: &Task,
        binding: Binding,
        actual: &Capture,
    ) -> Result<SharingStats, WorkerError> {
        if &actual.format != driver.format() {
            return Err(WorkerError::IncompatibleCheckpoint(driver.session()));
        }
        let baseline = match self.compatible(driver, task)? {
            Some(saved) => Some(saved.stats().clone()),
            None => self.store.baseline(self.history, task)?,
        };
        Ok(sample_capture(
            binding,
            actual,
            self.sample_tick()?,
            baseline.as_ref(),
        )?)
    }
}

fn checked(action: SharingAction, reply: SharingReply) -> Result<SharingReply, WorkerError> {
    match reply {
        SharingReply::Active if !action.enabled() => Err(StoreFailure::UnmatchedReply.into()),
        SharingReply::Active | SharingReply::Stopped | SharingReply::Pending => Ok(reply),
    }
}
