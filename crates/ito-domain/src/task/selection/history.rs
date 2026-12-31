//! Rebuild the current choice without retaining individual control replies.
//! A restore may reopen one confirmed choice or invalidate a pending fallback.

use super::{Creation, DomainError, Head, SelectionKey, SelectionVersion, Stage, Task};
use crate::{CreateOutcome, Desired, Generation, Revision, Start};

/// Bounded reconstruction facts. Storage must independently verify the
/// command chain, manifest and binding before rebuilding a task.
///
/// ```
/// use ito_domain::{SelectionHistory, SelectionKey};
/// fn accepted(key: SelectionKey) -> SelectionHistory {
///     SelectionHistory::rebuild(key, None, Some(key.selection_version), 1, 0).expect("first choice")
/// }
/// ```
///
/// ```compile_fail
/// use ito_domain::{SelectionHistory, SelectionKey};
/// fn accepted(key: SelectionKey) -> SelectionHistory {
///     SelectionHistory::rebuild(key, None, Some(key.selection_version), 1, 0).expect("first choice")
/// }
/// fn forge(history: &mut SelectionHistory) { history.observations = 0; }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectionHistory {
    head: Head,
    observations: u64,
    required_holds: u64,
}

impl SelectionHistory {
    /// Validate the request high-water mark, current priorities and cumulative
    /// replies. Count every recheck after restore, even on an older version.
    /// [`Task::rebuild_selection`] also checks the available restore cycles.
    pub fn rebuild(
        latest: SelectionKey,
        pending: Option<SelectionVersion>,
        confirmed: Option<SelectionVersion>,
        confirmations: u64,
        rejections: u64,
    ) -> Result<Self, DomainError> {
        Self::rebuild_after_preselection(
            latest,
            pending,
            confirmed,
            confirmations,
            rejections,
            SelectionVersion::INITIAL,
        )
    }

    /// Earlier queued requests were replaced before the first dispatch.
    /// They consumed commands but could not produce writer observations.
    pub fn rebuild_after_preselection(
        latest: SelectionKey,
        pending: Option<SelectionVersion>,
        confirmed: Option<SelectionVersion>,
        confirmations: u64,
        rejections: u64,
        first_deliverable: SelectionVersion,
    ) -> Result<Self, DomainError> {
        let invalid = DomainError::InvalidSelection;
        let high = latest.selection_version.get();
        let superseded = first_deliverable.get() - 1;
        if superseded >= high
            || pending.is_some_and(|v| v.get() <= superseded)
            || confirmed.is_some_and(|v| v.get() <= superseded)
        {
            return Err(invalid);
        }
        let observations = confirmations.checked_add(rejections).ok_or(invalid)?;
        // A refusal closes one version permanently. Each confirmation beyond
        // the other settled versions required a restore to reopen a choice.
        let settled = high - superseded - u64::from(pending.is_some());
        let successes = settled.checked_sub(rejections).ok_or(invalid)?;
        let reopened = confirmations.checked_sub(successes).ok_or(invalid)?;
        match (pending, confirmed) {
            (_, Some(active)) => {
                if successes == 0
                    || successes > active.get() - superseded
                    || active.get() > high
                    || pending.is_some_and(|v| v.get() != high || active.get() >= high)
                {
                    return Err(invalid);
                }
            }
            (Some(open), None) => {
                // Older choices can only reappear after a restore. Every
                // subsequent version must have been refused.
                if open.get() > high
                    || successes >= open.get() - superseded
                    || (open.get() < high && reopened == 0)
                {
                    return Err(invalid);
                }
            }
            (None, None) if rejections == 0 => return Err(invalid),
            (None, None) => {}
        }
        // A hold taken during replacement can erase the prior confirmation
        // without reopening it. The outstanding request already took its place.
        let lost_fallback = successes != 0 && confirmed.is_none();
        let stage = match pending {
            Some(version) => Stage::Pending {
                version,
                previous: confirmed,
            },
            None => Stage::Settled(confirmed),
        };
        Ok(Self {
            head: Head { latest, stage },
            observations,
            required_holds: reopened.max(u64::from(lost_fallback)),
        })
    }
}

impl Task {
    /// Reconstruct the last queued request before a writer has answered.
    /// Its commands already advanced both versions. No readback is possible.
    /// An initial choice shares the creating command with its start.
    pub fn rebuild_preselection(
        mut self,
        key: SelectionKey,
        start: Option<Start>,
    ) -> Result<Self, DomainError> {
        let inherited = match self.last_attempt() {
            None => Head::retired(key.manifest_id),
            Some(_) => Head::restart(key.manifest_id),
        };
        if self
            .selection
            .is_some_and(|head| !self.needs_full_recheck() || head != inherited)
            || (self.execution().generation != crate::Generation::FIRST
                && !self.needs_full_recheck())
            || !self.accepted_versions(key, start)
            || matches!(
                self.creation(),
                Creation::Bound(..)
                    | Creation::Quarantined {
                        recorded: CreateOutcome::Bound(_),
                        ..
                    }
            )
        {
            return Err(DomainError::InvalidSelection);
        }
        self.selection = Some(Head {
            latest: key,
            stage: Stage::Pending {
                version: key.selection_version,
                previous: None,
            },
        });
        Ok(self)
    }

    /// Apply validated selection history after rebuilding intent and progress.
    /// Commands already advanced both versions. Each observed outcome adds
    /// one revision, including refusals and post-restore rechecks.
    pub fn rebuild_selection(
        mut self,
        history: SelectionHistory,
        verified_cycles: u64,
        start: Option<Start>,
    ) -> Result<Self, DomainError> {
        let head = history.head;
        let held = self.frozen_after_restore();
        let unverified = held && matches!(head.stage, Stage::Pending { .. });
        let bound = matches!(
            self.creation(),
            Creation::Bound(..)
                | Creation::Quarantined {
                    recorded: CreateOutcome::Bound(_),
                    ..
                }
        );
        if (self.selection.is_some()
            && (self.execution().generation == crate::Generation::FIRST
                || self.selection != Some(Head::restart(head.latest.manifest_id))))
            || !bound
            || !self.accepted_versions(head.latest, start)
            || history.required_holds.saturating_sub(u64::from(unverified)) > verified_cycles
            || (held && head.confirmed().is_some())
        {
            return Err(DomainError::InvalidSelection);
        }
        self.revision = self
            .revision
            .get()
            .checked_add(history.observations)
            .and_then(Revision::new)
            .ok_or(DomainError::VersionExhausted)?;
        self.selection = Some(head);
        Ok(self)
    }

    // A terminal remove, a pause after a running start or a resume before
    // dispatch consumes a command that cannot stand in for a file choice.
    fn accepted_versions(&self, key: SelectionKey, start: Option<Start>) -> bool {
        let intent = self.desired();
        let reserved = match start {
            // A successor can inherit an initial choice accepted at version one.
            None if self.selection.is_some()
                && self.execution().generation != Generation::FIRST =>
            {
                u64::from(intent != Desired::Run)
            }
            None => 1 + u64::from(intent != Desired::Run),
            Some(_) if self.execution().generation != Generation::FIRST => return false,
            Some(Start::Run) => u64::from(intent != Desired::Run),
            // A paused dispatch consumed the check itself. A later
            // resume or removal needs its own additional command.
            Some(Start::Paused) if self.needs_full_recheck() && self.last_attempt().is_some() => {
                1 + u64::from(intent != Desired::Paused)
            }
            Some(Start::Paused) if self.last_attempt().is_some() => {
                1 + u64::from(intent != Desired::Run)
            }
            Some(Start::Paused) => u64::from(intent != Desired::Paused),
        };
        self.control_version
            .get()
            .checked_sub(reserved)
            .is_some_and(|count| key.selection_version.get() <= count)
    }
}
