//! Reconstruct a snapshot from retained facts without replaying unbounded histories.
//! Rebuilding grants no authority to dispatch, release a claim or contact a driver.

use super::{Desired, Download, Phase, Task, TransitionError};
use crate::{Binding, ControlVersion, CreateAttempt, Revision};

impl Task {
    /// Rebuild a persisted dispatch without replaying an unbounded retry history.
    ///
    /// The revision is the one recorded when this delivery was authorized.
    /// Earlier commands may have advanced it independently of attempts. A
    /// rebuilt dispatch never grants permission to call the driver.
    pub fn rebuild_dispatch(
        download: Download,
        attempt: CreateAttempt,
        revision: Revision,
    ) -> Result<Self, TransitionError> {
        let owner = attempt.execution;
        let mut sent =
            Self::new(owner.task, owner.id, owner.session, download).dispatch(attempt)?;
        if revision.get() < sent.revision.get() {
            return Err(TransitionError::UnexpectedAttempt);
        }
        sent.revision = revision;
        Ok(sent)
    }

    /// Rebuild intent after reconstructing delivery facts. The last dispatch
    /// revision already includes all user commands through `at_dispatch`.
    /// Supply counts of accepted pauses and resumes since that dispatch.
    /// With no dispatch, count from the initial version.
    pub fn rebuild_control(
        mut self,
        at_dispatch: ControlVersion,
        current: ControlVersion,
        desired: Desired,
        pause_requests: u64,
        resume_requests: u64,
    ) -> Result<Self, TransitionError> {
        let invalid = TransitionError::InvalidControlHistory;
        // Every dispatch requires Run. Other versioned commands may leave
        // that intent unchanged, regardless of the parity of either version.
        if self.control_version != ControlVersion::INITIAL
            || (self.last_attempt().is_none() && at_dispatch != ControlVersion::INITIAL)
            || at_dispatch.get() > self.revision.get()
        {
            return Err(invalid);
        }
        let live_version = current.get() - u64::from(desired == Desired::Removed);
        let changes = live_version.checked_sub(at_dispatch.get()).ok_or(invalid)?;
        if pause_requests.checked_add(resume_requests).ok_or(invalid)? > changes {
            return Err(invalid);
        }
        let intent = match pause_requests.checked_sub(resume_requests) {
            Some(0) => Desired::Run,
            Some(1) => Desired::Paused,
            _ => return Err(invalid),
        };
        self.phase = Phase::Claimed(intent);
        self.control_version = ControlVersion::new(live_version).ok_or(invalid)?;
        self.revision = self
            .revision
            .get()
            .checked_add(changes)
            .and_then(Revision::new)
            .ok_or(TransitionError::VersionExhausted)?;
        if desired == Desired::Removed {
            return Ok(self.remove(self.execution().task, self.control_version)?.0);
        }
        if self.desired() != desired {
            return Err(invalid);
        }
        Ok(self)
    }

    /// Rebuild revision offsets since the latest dispatch without depending
    /// on prunable events. Each verified recovery contributes a hold and a
    /// verification. Each control observation contributes one further revision.
    pub fn rebuild_progress(
        mut self,
        verified_cycles: u64,
        pause_changes: u64,
        paused: &[Binding],
        released: bool,
    ) -> Result<Self, TransitionError> {
        if pause_changes > 0 && self.writers.is_empty() {
            return Err(TransitionError::NotReady);
        }
        self.revision = verified_cycles
            .checked_mul(2)
            .and_then(|offset| offset.checked_add(pause_changes))
            .and_then(|offset| offset.checked_add(self.revision.get()))
            .and_then(Revision::new)
            .ok_or(TransitionError::VersionExhausted)?;
        self.writers.replace_paused(paused)?;
        if released {
            // A writer discovered later can contradict a previous release.
            // Retain the tombstone without taking a new owner's claim.
            self.release_projection()
        } else {
            Ok(self)
        }
    }
}
