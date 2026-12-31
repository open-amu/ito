//! The acceptance fingerprint includes the verified origin, exact content
//! layout and immutable selected set. A command header alone grants nothing.

use crate::{
    acceptance::{Receipt, Request},
    files::{MAX_TARGETS, Manifest, Payload, PayloadLease, PayloadRoot},
    sources::{ContentId, MetainfoLayout},
    store::{CommitPlan, StoreFailure},
};
use alloc::vec::Vec;
use ito_domain::{Binding, FileId, ManifestId, Selection, SelectionKey, Task};

/// Bound memory for a metadata layout and a full priority readback. This
/// limit counts padding and is independent of the number of open files.
pub const MAX_SLOTS: usize = 8192;

/// Evidence for the exact layout supplied to selection admission.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SelectionOrigin {
    /// The task has never been dispatched. No binding may be fabricated.
    Metainfo(ContentId),
    /// The host verified the layout from a live writer.
    Writer(Binding),
}

/// Metadata resolved by the trusted host for this task. Admission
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
/// fn forge(input: &mut SelectionInput) { input.origin = input.origin(); }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SelectionInput {
    origin: SelectionOrigin,
    choice: Selection,
}

impl SelectionInput {
    /// Reject oversized groups before allocating any files. The caller
    /// must verify metadata provenance before supplying the first choice.
    pub fn new(binding: Binding, choice: Selection) -> Result<Self, StoreFailure> {
        Self::from_choice(SelectionOrigin::Writer(binding), choice)
    }

    /// Resolve the first choice without opening a session. The task's
    /// original content identity is checked again inside acceptance.
    pub fn before_dispatch(
        input: &dyn MetainfoLayout,
        manifest: ManifestId,
        files: &[FileId],
    ) -> Result<Self, StoreFailure> {
        if files.len() > MAX_TARGETS {
            return Err(StoreFailure::OutOfRange);
        }
        let (bytes, layout) = input
            .for_manifest(manifest)
            .map_err(|_| StoreFailure::InvalidPlan)?;
        let choice =
            Selection::new(&layout, manifest, files).map_err(|_| StoreFailure::InvalidPlan)?;
        Self::from_choice(SelectionOrigin::Metainfo(bytes.content_id()), choice)
    }

    /// Prepare the next version of a verified, still unsent choice. Pass
    /// the prior explicit request, never an inherited default. The task
    /// and the store recheck the prior version before acceptance.
    pub fn replace_before_dispatch(self, latest: SelectionKey) -> Result<Self, StoreFailure> {
        let SelectionOrigin::Metainfo(_) = self.origin else {
            return Err(StoreFailure::InvalidPlan);
        };
        let next = self
            .choice
            .for_recheck(latest)
            .map_err(|_| StoreFailure::InvalidPlan)?;
        Self::from_choice(self.origin, next)
    }

    fn from_choice(origin: SelectionOrigin, choice: Selection) -> Result<Self, StoreFailure> {
        if choice.manifest().slot_count() > MAX_SLOTS
            || choice.files().len() > MAX_TARGETS
            || choice.manifest_id().get() > i64::MAX as u64
            || choice.selection_version().get() > i64::MAX as u64
        {
            return Err(StoreFailure::OutOfRange);
        }
        Ok(Self { origin, choice })
    }

    /// Provenance remains part of replay even after a writer has answered.
    pub fn origin(&self) -> SelectionOrigin {
        self.origin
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
        /// Cleaned names for new file IDs only, in the same order.
        names: Option<super::PayloadNames>,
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
