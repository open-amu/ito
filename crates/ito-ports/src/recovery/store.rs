//! Recovery transactions verify the profile barrier and outstanding claims.

use alloc::vec::Vec;
use core::num::NonZeroU16;

use ito_domain::TaskId;

use super::ProfileInventory;
use crate::store::{CommitPlan, History, StoreFailure};

/// A restore can lose entire tasks. The barrier is profile-wide even when
/// the backup is empty. The watermark invalidates a concurrent stale survey.
pub trait RecoveryStore {
    /// A keyset page of owners and unresolved late writers. No transaction
    /// survives this call. Scheduling must recheck every task before acting.
    fn recovery_page(
        &self,
        history: History,
        after: Option<TaskId>,
        limit: NonZeroU16,
    ) -> Result<Vec<TaskId>, StoreFailure>;

    /// Capture a durable event watermark while dispatch is blocked.
    fn recovery_watermark(&self, history: History) -> Result<Option<u64>, StoreFailure>;

    /// Check the survey and commit all hold transitions or none.
    fn verify_inventory(
        &self,
        history: History,
        watermark: u64,
        survey: ProfileInventory,
    ) -> Result<bool, StoreFailure>;

    /// Verify every remaining stop obligation and delete only this execution's
    /// claim. False means evidence is still missing.
    fn release_claim(&self, history: History, plan: CommitPlan) -> Result<bool, StoreFailure>;
}
