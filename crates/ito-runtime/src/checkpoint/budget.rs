//! Reserve the immutable file group before loading it, then charge the
//! actual picker width before storage or a driver can materialize its bits.

#[cfg(test)]
mod tests;

use super::{
    CheckpointDriver, CheckpointStore, Checkpoints, DriverResolver, Permit, Selection,
    StoreFailure, Task, WorkerError,
};
use crate::files::{LAYOUT_SLOT_BYTES, group_bytes};
use ito_ports::{
    checkpoint::{GroupSize, MAX_PIECES},
    files::{MAX_SLOTS, MAX_TARGETS, Manifest, Payload},
};

// A restart can inspect an already sealed group during an unresolved
// motion. It cannot use that exception to take a new sample.
pub(super) enum GroupRead {
    Current,
    Restart,
}

pub(super) struct Workspace {
    pub(super) choice: Selection,
    pub(super) base: Manifest,
    pub(super) payloads: Vec<Payload>,
}

// A generated payload name contains the prefix and a 128-bit hex token.
// Leave space for allocator rounding on both the name and its lookup key.
const PAYLOAD_PATH_BYTES: usize = 64;

// Two physical groups may coexist during pinning or predecessor checks.
// Charge one relative name in addition to the immutable token keys. Bound the
// payload count across older selections too, using the immutable slot count.
fn layout_bytes(size: GroupSize) -> Result<usize, StoreFailure> {
    if !(1..=MAX_SLOTS).contains(&size.slot_count) {
        return Err(StoreFailure::OutOfRange);
    }
    // The selected file counts coexist with their final shared slice
    // during conversion. No bitmap is retained by an observation.
    let payload_bytes = size
        .slot_count
        .min(MAX_TARGETS)
        .checked_mul(
            size_of::<Payload>()
                + 2 * PAYLOAD_PATH_BYTES
                + ito_ports::files::MAX_PATH_BYTES
                + size_of::<ito_domain::FileProgress>(),
        )
        .ok_or(StoreFailure::OutOfRange)?;
    group_bytes(size.target_count)?
        .checked_add(payload_bytes)
        .and_then(|n| n.checked_mul(2))
        .and_then(|n| n.checked_add(size.slot_count.checked_mul(LAYOUT_SLOT_BYTES)?))
        .ok_or(StoreFailure::OutOfRange)
}

// At peak, one saved or scheduled vector coexists with the native reply
// and its decoded readback. A recheck keeps this reservation between turns.
fn picker_bytes(piece_count: u64) -> Result<usize, StoreFailure> {
    let count = usize::try_from(piece_count).map_err(|_| StoreFailure::OutOfRange)?;
    if !(1..=MAX_PIECES).contains(&count) {
        return Err(StoreFailure::OutOfRange);
    }
    count.checked_mul(3).ok_or(StoreFailure::OutOfRange)
}

impl<S: CheckpointStore, R: DriverResolver<Driver: CheckpointDriver> + ?Sized>
    Checkpoints<'_, S, R>
{
    pub(super) fn workspace(
        &self,
        permit: &mut Permit,
        task: &Task,
        purpose: GroupRead,
    ) -> Result<Workspace, WorkerError> {
        self.load_workspace(permit, task, || match purpose {
            GroupRead::Current => self.store.group(self.history, task),
            GroupRead::Restart => self.store.restart_group(self.history, task),
        })
    }

    pub(super) fn load_workspace(
        &self,
        permit: &mut Permit,
        task: &Task,
        load: impl FnOnce() -> Result<(Selection, Manifest, Vec<Payload>), StoreFailure>,
    ) -> Result<Workspace, WorkerError> {
        let size = self.store.group_size(self.history, task)?;
        permit.charge(layout_bytes(size)?)?;
        let (choice, base, payloads) = load()?;
        let layout = choice.manifest();
        if size.target_count != base.artifacts.len() || size.slot_count != layout.slot_count() {
            return Err(StoreFailure::StalePlan.into());
        }
        permit.charge(picker_bytes(layout.piece_count())?)?;
        Ok(Workspace {
            choice,
            base,
            payloads,
        })
    }
}
