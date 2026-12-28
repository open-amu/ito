//! A private slot belongs to the live writer, beyond scheduler expiry or
//! route changes. Only a new network grant may reopen a retired roster.

use super::{
    Live, ManagedWrite, Mode, NetworkAction, Owner, SourcePrivacy, TrackerError, TrackerSlot,
};
use ito_domain::NetworkSettings;
use ito_ports::network::NetworkConnections;

#[derive(Default)]
pub(in crate::backend::transfer) enum PrivateTracker {
    #[default]
    Unused,
    Active(TrackerSlot),
    Failed(TrackerSlot),
}

impl<W: ManagedWrite> Owner<W> {
    fn private_writer(&mut self, action: &NetworkAction) -> Result<&mut Live<W>, TrackerError> {
        if action.context.privacy != SourcePrivacy::Private || !self.allows_transport() {
            return Err(TrackerError::Forbidden);
        }
        self.transport(action)
            .filter(|live| live.route.authorizes(action))
            .ok_or(TrackerError::Cancelled)
    }

    pub(super) fn select_private_tracker(
        &mut self,
        action: &NetworkAction,
        slot: TrackerSlot,
    ) -> Result<(), TrackerError> {
        let live = self.private_writer(action)?;
        match live.private_tracker {
            PrivateTracker::Active(current) if current != slot => Err(TrackerError::Forbidden),
            PrivateTracker::Failed(current) if current != slot => {
                // Withdrawal also empties the native candidate list. Never
                // reinstate the same sequence, even if the policy is unchanged.
                live.withdraw_transport()
                    .map_err(|_| TrackerError::Cancelled)?;
                let mode = Mode::Trackers(SourcePrivacy::Private);
                let closed = (NetworkSettings::CLOSED, NetworkConnections::default());
                if live.measure(mode) == Ok(closed) {
                    live.private_tracker = PrivateTracker::Active(slot);
                }
                Err(TrackerError::Cancelled)
            }
            PrivateTracker::Unused | PrivateTracker::Active(_) | PrivateTracker::Failed(_) => {
                live.private_tracker = PrivateTracker::Active(slot);
                Ok(())
            }
        }
    }

    pub(super) fn private_tracker_failed(&mut self, action: &NetworkAction, slot: TrackerSlot) {
        if let Ok(live) = self.private_writer(action)
            && matches!(live.private_tracker, PrivateTracker::Active(current) if current == slot)
        {
            live.private_tracker = PrivateTracker::Failed(slot);
        }
    }
}
