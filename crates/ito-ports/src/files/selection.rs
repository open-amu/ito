//! The acceptance fingerprint includes the verified binding, exact content
//! layout and immutable selected set. A command header alone grants nothing.

use crate::{
    acceptance::{Receipt, Request},
    files::{MAX_TARGETS, Manifest, Payload, PayloadLease, PayloadRoot},
    store::{CommitPlan, StoreFailure},
};
use alloc::vec::Vec;
use ito_domain::{Binding, Selection, Task};

/// Bound memory for a metadata layout and a full priority readback. This
/// limit counts padding and is independent of the number of open files.
pub const MAX_SLOTS: usize = 8192;

/// Metadata resolved by the trusted host for this exact writer. Admission
/// still checks the principal, ownership, layout and version in storage.
///
/// ```
/// use ito_ports::files::SelectionInput;
/// fn count(input: &SelectionInput) -> usize { input.choice().files().len() }
/// ```
///
/// ```compile_fail
/// use ito_ports::files::SelectionInput;
/// fn count(input: &SelectionInput) -> usize { input.choice().files().len() }
/// fn forge(input: &mut SelectionInput) { input.binding = input.binding(); }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectionInput {
    binding: Binding,
    choice: Selection,
}

impl SelectionInput {
    /// Reject oversized groups before allocating any files. The caller
    /// must verify metadata provenance before supplying the first choice.
    pub fn new(binding: Binding, choice: Selection) -> Result<Self, StoreFailure> {
        if choice.manifest().slot_count() > MAX_SLOTS
            || choice.files().len() > MAX_TARGETS
            || choice.manifest_id().get() > i64::MAX as u64
            || choice.selection_version().get() > i64::MAX as u64
        {
            return Err(StoreFailure::OutOfRange);
        }
        Ok(Self { binding, choice })
    }

    /// Writer lifetime that supplied the verified layout.
    pub fn binding(&self) -> Binding {
        self.binding
    }

    /// Full, canonical request, retained unchanged for retries.
    pub fn choice(&self) -> &Selection {
        &self.choice
    }
}

/// One authenticated read snapshot. Old receipts are resolved before
/// reopening any files, including after removal or a later change.
pub enum SelectionAdmission {
    /// Return the original result without allocating anything.
    Replay(Receipt),
    /// Plan outside the transaction. Reuse only already reserved objects.
    Fresh {
        /// Current owner and command versions.
        task: alloc::boxed::Box<Task>,
        /// Fixed auxiliary group under the original drain guard.
        base: Manifest,
        /// Previously claimed subset of the requested files in ID order.
        existing: Vec<Payload>,
    },
    /// No visible task. Never reveal metadata across grants.
    Missing,
}

/// Only the host may extend a live, managed container after discovery.
pub trait SelectionStore {
    /// Check admission and all live claims. Repeat under the original
    /// [PayloadRoot::guard_payloads] lock before allocating any file. No
    /// transaction survives the call. On conflict reload task and content.
    fn prepare_selection(
        &self,
        request: Request,
        input: &SelectionInput,
    ) -> Result<SelectionAdmission, StoreFailure>;

    /// Commit a pinned full set and its immutable receipt together. The
    /// borrowed pin may close after return. Resolve uncertain outcomes by
    /// replaying the same request and never reuse an uncommitted candidate.
    fn commit_selection<F: PayloadRoot>(
        &self,
        request: Request,
        plan: CommitPlan,
        input: SelectionInput,
        lease: &PayloadLease<F>,
    ) -> Result<Receipt, StoreFailure>;
}
