//! A stop inventory permits bounded pages. A priority readback must fit
//! in full, including disabled slots and padding, before authorizing a call.

use ito_domain::InstanceId;
use ito_ports::{
    control::{Action, ActionKind, Child, Report, StopPageRequest},
    files::MAX_SLOTS,
    store::StoreFailure,
};

use super::{Lane, Permit, Scheduler};

const CONTROL_HEADER: usize =
    size_of::<Action>() + size_of::<StopPageRequest>() + size_of::<Report>();
pub(super) const CONTROL_BYTES: usize = CONTROL_HEADER + size_of::<Child>();
pub(super) const MAX_CONTROL_BYTES: usize = 8 * 1024;
const SELECTION_REPLY_BYTES: usize = CONTROL_HEADER + MAX_SLOTS * size_of::<bool>();

// Readbacks cannot be paged. Fresh admission and actual dispatch must
// agree on the largest complete vector and the pinned input snapshots.
pub(super) fn selection_dispatch_bytes() -> Result<usize, StoreFailure> {
    crate::files::selection_bytes()?
        .checked_add(SELECTION_REPLY_BYTES)
        .ok_or(StoreFailure::OutOfRange)
}

// Limits admit at least one child in both lanes. One complete
// action and its reply share the same reservation.
const fn child_capacity(bytes: usize) -> usize {
    (bytes - CONTROL_HEADER) / size_of::<Child>()
}

impl Scheduler {
    pub(crate) fn control(
        &self,
        instance: InstanceId,
        kind: ActionKind,
    ) -> Result<Permit, StoreFailure> {
        let (lane, bytes) = match kind {
            ActionKind::Select(_) => (Lane::Ordinary, selection_dispatch_bytes()?),
            ActionKind::Pause | ActionKind::Resume => {
                (Lane::Ordinary, self.0.limits.control_bytes())
            }
            ActionKind::Stop => (Lane::Urgent, self.0.limits.control_bytes()),
        };
        self.acquire(lane, bytes, Some(instance))
    }

    /// Number of child lifetimes that fit in one page, regardless of the
    /// total membership sealed by the stop.
    /// Both lanes must fit the reply. A stop page uses at most 8 KiB.
    /// Spare vector capacity is discarded before handoff to storage.
    pub fn stop_child_limit(&self) -> usize {
        child_capacity(self.0.limits.control_bytes())
    }

    pub(crate) fn inspection(&self, action: Action) -> Result<Permit, StoreFailure> {
        let bytes = self.reply_bytes(matches!(action.kind, ActionKind::Select(_)));
        self.acquire(
            Lane::Urgent,
            bytes,
            Some(action.binding.attempt.execution.session.instance),
        )
    }

    pub(crate) fn notification(&self, selected: bool) -> Result<Permit, StoreFailure> {
        self.urgent(self.reply_bytes(selected))
    }

    fn reply_bytes(&self, selected: bool) -> usize {
        if selected {
            SELECTION_REPLY_BYTES
        } else {
            self.0.limits.control_bytes()
        }
    }

    // If the driver sends a priority vector for an unrelated control,
    // its quarantine must still fit the original action's reservation.
    pub(crate) fn unexpected_slot_limit(&self) -> usize {
        (self.0.limits.control_bytes() - CONTROL_HEADER) / size_of::<bool>()
    }
}
