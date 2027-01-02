//! Upload authorization is local to one installed selection and lifetime.
//! A durable request may be sent once. Lost replies require inspection.

use crate::{
    checkpoint::CheckpointDriver,
    store::{History, StoreFailure},
};
use ito_domain::{Binding, CheckpointSerial, SelectionKey};

/// An absolute upload setting ordered by the binding's sealed checkpoint
/// serial. Neither a selection nor a new binding can borrow a prior grant.
///
/// ```
/// use ito_ports::sharing::SharingAction;
/// fn requested(action: SharingAction) -> bool { action.enabled() }
/// ```
/// ```compile_fail
/// use ito_ports::sharing::SharingAction;
/// fn requested(action: SharingAction) -> bool { action.enabled() }
/// fn forge(action: &mut SharingAction) { action.enabled = true; }
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SharingAction {
    history: History,
    binding: Binding,
    selection: SelectionKey,
    serial: CheckpointSerial,
    enabled: bool,
    needs_recheck: bool,
}

impl SharingAction {
    /// Store history that issued this request.
    pub fn history(self) -> History {
        self.history
    }

    /// The original writer, including its instance epoch.
    pub fn binding(self) -> Binding {
        self.binding
    }

    /// Only this installed priority vector can be shared.
    pub fn selection(self) -> SelectionKey {
        self.selection
    }

    /// Requests for this binding must be strictly increasing.
    pub fn serial(self) -> CheckpointSerial {
        self.serial
    }

    /// A suspect piece blocks the entire sender until the next verified observation.
    pub fn needs_recheck(self) -> bool {
        self.needs_recheck
    }

    /// False revokes uploads without pausing downloads or losing files.
    pub fn enabled(self) -> bool {
        self.enabled
    }
}

/// Only a matching physical readback may report a settled setting.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharingReply {
    /// Uploads are enabled. Zero network traffic is possible.
    Active,
    /// Uploads are disabled and outstanding uploads have drained.
    Stopped,
    /// No conclusive answer yet. Poll the same action, never replay it.
    Pending,
}

/// Optional independent upload switch on an already verified picker.
/// The driver must disable uploads on pause, recheck, selection change,
/// shutdown and removal. Refuse stale histories, bindings or priorities.
/// Reject older serials even when a delayed grant arrives after revocation.
pub trait SharingDriver: CheckpointDriver {
    /// Close the local upload gate immediately on a policy change or an
    /// ambiguous observation. Idempotent, never enables or proves drainage.
    /// Refuse foreign bindings and histories. Only a fresh committed grant
    /// may reopen the gate, never a duplicate or an inspection.
    fn inhibit_sharing(&self, history: History, binding: Binding) -> Result<(), StoreFailure>;

    /// Apply one freshly committed request, returning Pending when a later
    /// readback is needed. On failure only inspect this same request.
    fn share(&self, action: SharingAction) -> Result<SharingReply, StoreFailure>;

    /// Read back exactly this request without activating a stale upload.
    /// A superseded or foreign request returns StalePlan.
    fn inspect_sharing(&self, action: SharingAction) -> Result<SharingReply, StoreFailure>;
}

mod intent;
mod store;

pub use intent::SharingIntent;
pub use store::{SharingDirective, SharingStatus, SharingStore};
