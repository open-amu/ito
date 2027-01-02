//! Policy is task-local. Send grants are shorter lived: a new writer,
//! selection, control version or backup activation invalidates them.

use super::SharingAction;
use crate::{
    checkpoint::{Checkpoint, CheckpointStore},
    store::{CommitPlan, History, StoreFailure},
};
use ito_domain::{
    Binding, CheckpointSerial, DomainError, SelectionProgress, SharingEnd, SharingPolicy, Task,
};

/// Host configuration is not a send right. Each physical transition needs
/// its own durable checkpoint and can be inspected after a lost response.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SharingDirective {
    /// Replace the host's policy and invalidate any outstanding grant.
    Configure(SharingPolicy),
    /// The current policy and exact setting were checked against this seal.
    Authorize(SharingPolicy, SharingAction),
}

/// Read-only projection. A retained action is for inspection only.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SharingStatus {
    /// Disabled until the host explicitly chooses a policy.
    pub policy: SharingPolicy,
    /// None if no setting has been sent under this control version.
    pub latest: Option<SharingAction>,
    /// A prior seal met the current application goal. A later change
    /// of counters alone can never request a second start.
    pub reached: Option<SharingEnd>,
}

impl SharingStatus {
    /// The policy to use when planning a fresh action or inspecting a
    /// retained one. Keep the requested policy intact for the host.
    pub fn effective_policy(&self) -> SharingPolicy {
        if self.reached.is_some() {
            SharingPolicy::Disabled
        } else {
            self.policy.clone()
        }
    }

    /// Reconstruct a matching inspection key. The store checks provenance,
    /// the current control version and ownership before returning this view.
    pub fn rebuild(
        policy: SharingPolicy,
        history: History,
        task: &Task,
        binding: Binding,
        serial: CheckpointSerial,
        enabled: bool,
        needs_recheck: bool,
    ) -> Result<Self, StoreFailure> {
        if enabled && needs_recheck {
            return Err(StoreFailure::Corrupt);
        }
        let selection = task.confirmed_selection().ok_or(StoreFailure::StalePlan)?;
        task.check_capture(binding, selection, false)
            .map_err(|_| StoreFailure::StalePlan)?;
        if task
            .checkpoint_serial()
            .is_none_or(|head| head.get() < serial.get())
        {
            return Err(StoreFailure::Corrupt);
        }
        Ok(Self {
            policy,
            reached: None,
            latest: Some(SharingAction {
                history,
                binding,
                selection,
                serial,
                enabled,
                needs_recheck,
            }),
        })
    }
}

impl SharingAction {
    /// Build a proposal from a newly fenced observation. Only a successful
    /// [SharingStore::save_sharing] grants one call. A backup activation,
    /// ambiguous commit or superseded proposal never grants a replay.
    pub(crate) fn propose(
        history: History,
        task: &Task,
        snapshot: &Checkpoint,
        policy: &SharingPolicy,
    ) -> Result<(Self, SelectionProgress), DomainError> {
        let binding = snapshot.binding();
        let choice = snapshot.selection();
        let selection = choice.key();
        task.check_checkpoint(binding, selection)?;
        if task.rechecking() {
            return Err(DomainError::NotReady);
        }
        let progress = snapshot.progress()?;
        let enabled = policy.enabled(
            task,
            binding,
            snapshot.stats(),
            progress.completion(),
            snapshot.needs_recheck(),
        );
        Ok((
            Self {
                history,
                binding,
                selection,
                serial: snapshot.serial(),
                enabled,
                needs_recheck: snapshot.needs_recheck(),
            },
            progress,
        ))
    }
}

/// A separate host authority for policy changes and verified sharing grants.
/// Never wait on a driver under the storage transaction.
pub trait SharingStore: CheckpointStore {
    /// Check the current lifetime and return an inspection key only when all
    /// coordinates still match. A stale read requires a fresh task snapshot.
    fn sharing_status(&self, history: History, task: &Task) -> Result<SharingStatus, StoreFailure>;

    /// Compare task, selection, policy and claim inside the writer transaction.
    /// Publish one seal and event with the directive, or roll back all three.
    /// After an ambiguous result use [Self::sharing_status] before proceeding.
    fn save_sharing(&self, history: History, plan: CommitPlan) -> Result<(), StoreFailure>;
}
