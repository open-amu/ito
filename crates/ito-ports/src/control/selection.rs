//! A control key alone never authorizes a driver to open files. The sender
//! must pin the exact payload group before acquiring permission to select.

use alloc::vec::Vec;
use ito_domain::{Binding, Selection, SelectionKey};

use super::{Action, ControlDriver, ControlStore, Proposal, Report};
use crate::{
    files::{Manifest, Payload, PayloadLease, PayloadRoot},
    store::{History, StoreFailure},
};

/// Driver that installs one selection while retaining the supplied handle.
/// Neither this call nor a complete readback authorizes opening the payload
/// barrier. Never reacquire a handle from metadata or reopen an unverified path.
pub trait SelectionDriver<W>: ControlDriver {
    /// Issue the new action once. Take ownership of the entire payload group
    /// until every writer using it drains. Resolve an uncertain result only
    /// by [ControlDriver::inspect_control] or a correlated notification.
    /// Removal may instead retire the action with a separately granted stop.
    fn select(&self, action: Action, selection: &Selection, handle: W) -> Report;
}

/// Additional host capability for issuing controls that transfer files.
/// The original action remains inspectable through [ControlStore] alone.
pub trait SelectionControlStore: ControlStore {
    /// Read a single authorized group for this binding. The caller owns the
    /// bounded snapshot, which grants no permission to send a command.
    fn selection_files(
        &self,
        history: History,
        binding: Binding,
        key: SelectionKey,
    ) -> Result<(Selection, Manifest, Vec<Payload>), StoreFailure>;

    /// An identity mismatch while pinning the current choice proves non-send
    /// only if no other worker has acquired a grant. Recheck the proposal,
    /// ownership and absence of an outstanding call in the same transaction.
    /// On conflict or an unknown commit reload the task before acting.
    fn reject_unpinned(&self, history: History, proposal: Proposal) -> Result<(), StoreFailure>;

    /// Revalidate the pinned group and grant the unique send right in one
    /// transaction. Do not send if commit is uncertain. Dropping an unused
    /// lease relinquishes the pin, never the durable file claim.
    fn begin_selection<F: PayloadRoot>(
        &self,
        history: History,
        proposal: Proposal,
        lease: &PayloadLease<F>,
    ) -> Result<Action, StoreFailure>;
}
