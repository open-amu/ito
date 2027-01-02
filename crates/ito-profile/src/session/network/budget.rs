//! Publish demand before the first policy so a host confirming several
//! running downloads sees one division. A request never grants transport.

use super::*;
use ito_domain::{NetworkPolicy, SharingPolicy};

impl SessionWorker<'_> {
    // Active uploaders still need peers after completion. An idle picker
    // serving local reads can hold its file lease without any transport.
    fn needs_peers(&self, task: &Task) -> bool {
        task.desired() == Desired::Run
            && task.confirmed_selection().is_some()
            && !task.rechecking()
            && (!task.completion().is_some_and(Completion::wanted_complete)
                || self.sharing == Some(ito_ports::sharing::SharingReply::Active))
    }

    pub(in crate::session) fn before_confirmation(
        &self,
        task: &Task,
        binding: Binding,
    ) -> Result<(), ProfileError> {
        let caps = self
            .driver
            .network_capabilities()
            .ok_or(DriverError::Invalid)?;
        let shared = self.shared;
        // A racing host confirmation wins. A normal network turn will
        // recheck eligibility before this writer can open any route.
        let mut members = match shared.configuring() {
            Err(ProfileError::Storage(StoreFailure::Busy)) => return Ok(()),
            other => other?,
        };
        if self.network.confirmed(shared)? {
            return Ok(());
        }
        if self.needs_peers(task)
            && task.writers().binding_paused(binding) == Some(false)
            && !self.hold.full()
            && !self.hold.files()
        {
            members.enter(binding, caps, Instant::now())?;
        } else {
            members.leave(binding, Instant::now());
        }
        Ok(())
    }

    pub(super) fn running(
        &self,
        task: &Task,
        binding: Binding,
        allowed: bool,
    ) -> Result<bool, ProfileError> {
        if self.needs_peers(task) {
            return Ok(true);
        }
        // A host restriction cannot wait on an unrelated picker workspace.
        if !allowed
            || task.desired() != Desired::Run
            || task.rechecking()
            || !matches!(task.selection(), Some(SelectionStatus::Confirmed(_)))
            || task.checkpoint_serial().is_none()
        {
            return Ok(false);
        }
        // A returning seed cannot enable its upload gate before the
        // transport starts. Use current eligibility only to request peers.
        // drive_sharing still needs its own fresh grant and readback.
        let policy = self.checkpoints.sharing_policy(binding)?;
        let goal = match &policy {
            SharingPolicy::Disabled | SharingPolicy::DuringDownload(_) => return Ok(false),
            SharingPolicy::Seed(goal) | SharingPolicy::Always(goal) => goal,
        };
        let observed = self.checkpoints.sharing(binding, goal)?;
        Ok(policy.permits(observed.stats(), observed.completion()))
    }

    pub(super) fn route_context(&self, authorised: bool) -> Result<NetworkContext, ProfileError> {
        let caps = self
            .driver
            .network_capabilities()
            .ok_or(DriverError::Invalid)?;
        Ok(NetworkContext {
            build: crate::info::supported_network(),
            driver: caps,
            // The runtime samples a live hold before approving a route.
            // Protocol availability is observed by the announcer alone.
            probe: NetworkCapabilities::ALL,
            source: NetworkCapabilities::ALL,
            privacy: self.privacy,
            output_authorized: !self.hold.full()
                && !self.hold.files()
                && self.transfer != Transfer::WaitingForSpace,
            user: if authorised {
                NetworkCapabilities::ALL
            } else {
                NetworkCapabilities::NONE
            },
        })
    }

    pub(super) fn share(
        &self,
        binding: Binding,
        caps: NetworkCapabilities,
        policy: &NetworkPolicy,
        allowed: bool,
    ) -> Result<Option<Review>, ProfileError> {
        let mut members = self.shared.configuring()?;
        members.enter(binding, caps, Instant::now())?;
        if !allowed {
            return Ok(Some(Review::Restricted));
        }
        if members.admitted(binding, policy) {
            return Ok(None);
        }
        // An explicit transport-only request never needs an SQL peer
        // reservation. Report its unfunded minimum once the divisor fits.
        if members.divisor(policy.settings()) <= policy.budget_shares() {
            return Ok(Some(Review::Restricted));
        }
        Ok(Some(Review::Waiting))
    }
}
