//! A host may commit a file-backed dispatch or release only while holding
//! the corresponding physical lease. The database rechecks the entire group.

use alloc::vec::Vec;
use ito_domain::{CreateAttempt, Download, TaskId};

use super::{DrainLease, FileIdentity, FileRoot, Manifest, Target, WriteLease};
use crate::{
    acceptance::{AcceptanceStore, Admission, Receipt, Request},
    delivery::{CreateDriver, CreateEvidence, DeliveryStore},
    store::{CommitPlan, History, StoreFailure},
};

/// A trusted adapter must keep the entire writer alive until all children
/// stop, flush and detach. Never reopen a target using an unchecked path.
pub trait ManagedDriver<W>: CreateDriver {
    /// Invoked once, only after the exact manifest and attempt commit.
    fn create_files(
        &self,
        attempt: CreateAttempt,
        download: Download,
        manifest: &Manifest,
        writer: W,
    ) -> CreateEvidence;
}

/// Trusted host access. Ordinary acceptance and delivery must reject a
/// mismatched replay or a managed dispatch missing its lease.
pub trait FileStore: AcceptanceStore + DeliveryStore {
    /// Recheck the grant before allocating a private directory. Replays must
    /// match the root and ordered names and roles, including after removal.
    fn prepare_files(
        &self,
        request: Request,
        root: FileIdentity,
        targets: Vec<Target>,
    ) -> Result<Admission, StoreFailure>;
    /// Accept the task, all claims, receipt, create action and event atomically.
    fn commit_files(
        &self,
        request: Request,
        plan: CommitPlan,
        manifest: Manifest,
    ) -> Result<Receipt, StoreFailure>;
    /// Read the immutable group size before charging for a bounded copy.
    fn target_count(&self, history: History, task: TaskId) -> Result<usize, StoreFailure>;
    /// Obtain the complete group for a currently held output.
    fn manifest(&self, history: History, task: TaskId) -> Result<Manifest, StoreFailure>;
    /// Persist the dispatch only while every file is pinned.
    fn dispatch_files<F: FileRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        lease: &WriteLease<F>,
    ) -> Result<(), StoreFailure>;
    /// Recheck stop obligations and compare the pinned group before releasing.
    fn release_files<F: FileRoot>(
        &self,
        history: History,
        plan: CommitPlan,
        lease: &DrainLease<F>,
    ) -> Result<bool, StoreFailure>;
}
