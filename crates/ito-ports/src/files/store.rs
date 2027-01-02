//! A host may commit a file-backed dispatch or release only while holding
//! the corresponding physical lease. The database rechecks the entire group.

use alloc::vec::Vec;
use ito_domain::{CreateAttempt, Download, TaskId};

use super::{DrainLease, FileIdentity, FileRoot, Manifest, Target, WriteLease};
use crate::{
    acceptance::{AcceptanceStore, Admission, Receipt, Request},
    delivery::{CreateDriver, CreateEvidence, DeliveryStore},
    sources::{ContentId, MetainfoBytes, MetainfoStore},
    store::{CommitPlan, History, StoreFailure},
};

/// A trusted adapter must keep the write handle alive until all children
/// stop, flush and detach. Never reopen a target using an unchecked path.
pub trait ManagedDriver<W>: CreateDriver {
    /// Report the immutable identity of the exact registration used by
    /// create_files. Wrappers must forward it from the underlying driver.
    /// Return None only when no metainfo can be loaded. This lookup must
    /// perform no I/O or transfer and cannot grant a writer.
    fn content_id(&self) -> Option<ContentId>;

    /// Invoked once, only after the exact manifest and attempt commit.
    fn create_files(
        &self,
        attempt: CreateAttempt,
        download: Download,
        manifest: &Manifest,
        handle: W,
    ) -> CreateEvidence;
}

/// Routing and admission facts only. A header survives release and cannot
/// establish a claim or authorize access to any file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ManifestHeader {
    /// Original registration token, independent of the host's root order.
    pub root: FileIdentity,
    /// Size of the immutable base group, excluding selected payloads.
    pub target_count: usize,
    /// Stored content slots including padding, zero before first selection.
    /// A waiting successor can refer to its predecessor's immutable layout.
    pub slot_count: usize,
}

impl ManifestHeader {
    /// Upper bound for either group when materializing base and payloads.
    pub fn width(self) -> usize {
        self.target_count.max(self.slot_count)
    }
}

/// Trusted host access. Ordinary acceptance and delivery must reject a
/// mismatched replay or a managed dispatch missing its lease.
pub trait FileStore: AcceptanceStore + DeliveryStore + MetainfoStore {
    /// Recheck the grant before allocating a private directory. Replays must
    /// match the root and ordered names and roles, including after removal.
    fn prepare_files(
        &self,
        request: Request,
        root: FileIdentity,
        targets: Vec<Target>,
        content_id: Option<ContentId>,
    ) -> Result<Admission, StoreFailure>;
    /// Accept the task, all claims, receipt, create action and event atomically.
    fn commit_files(
        &self,
        request: Request,
        plan: CommitPlan,
        manifest: Manifest,
        metainfo: Option<MetainfoBytes>,
    ) -> Result<Receipt, StoreFailure>;
    /// Read the active execution's root and group size together, including
    /// after release. Obtain a fresh manifest before acquiring custody.
    fn manifest_header(
        &self,
        history: History,
        task: TaskId,
    ) -> Result<ManifestHeader, StoreFailure>;
    /// Obtain the complete group for a currently held output.
    fn manifest(&self, history: History, task: TaskId) -> Result<Manifest, StoreFailure>;
    /// Persist the dispatch only while every file is pinned.
    /// Recheck the registration against the task inside the grant transaction.
    fn dispatch_files<F: FileRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        lease: &WriteLease<F>,
        content_id: Option<ContentId>,
    ) -> Result<(), StoreFailure>;
    /// Recheck stop obligations and compare the pinned group before releasing.
    fn release_files<F: FileRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        lease: &DrainLease<F>,
    ) -> Result<bool, StoreFailure>;
}
