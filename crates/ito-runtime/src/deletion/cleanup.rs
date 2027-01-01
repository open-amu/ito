//! A single coordinator visits one released member per turn. Retain the
//! drain from the first inspection through the last conditional write.

use super::{Deletion, DeletionStore, StoreFailure};
use ito_engine::deletion::reconcile_deletion;
use ito_ports::{
    deletion::{DeletionFiles, DeletionId, DeletionPhase, DeletionPlan, DeletionRecord},
    files::{DrainLease, FileIdentity},
};

impl<S: DeletionStore> Deletion<'_, S> {
    /// Visit the next member strictly after the cursor. Advance even on a
    /// busy file or an omitted root. Resolve only the recorded root after
    /// release. At the end reset the cursor and return false so the host
    /// can wait before another pass. Each exclusive drain must be dropped
    /// before any wait. Shutdown prevents new rights and calls.
    pub fn step<'r, F: DeletionFiles + 'r>(
        &self,
        resolve: impl FnOnce(FileIdentity) -> Result<&'r F, StoreFailure>,
        cursor: &mut Option<DeletionId>,
        active: impl Fn() -> bool,
    ) -> Result<bool, StoreFailure> {
        if !active() {
            return Ok(false);
        }
        let _permit = self.scheduler.ordinary(256 * 1024)?;
        let Some((mut record, base)) = self.store.next_deletion(self.history, *cursor)? else {
            *cursor = None;
            return Ok(false);
        };
        if record.history != self.history || cursor.is_some_and(|after| record.number <= after) {
            return Err(StoreFailure::InvalidPlan);
        }
        *cursor = Some(record.number);
        let root = resolve(base.root)?;
        let lease = DrainLease::acquire(root, base)?;
        let (_, base) = lease.verified();
        let mut acknowledged = false;
        while active() {
            let location = root.deletion_location(lease.guard(), base, &record.member)?;
            let phase = reconcile_deletion(record.phase, location, acknowledged)
                .ok_or(StoreFailure::InvalidPlan)?;
            if !active() {
                break;
            }
            self.advance(&mut record, phase, &lease)?;
            use DeletionPhase::*;
            let retry = match phase {
                Isolating => Pending,
                Erasing => Isolated,
                Isolated => continue,
                Removed | Skipped | Unknown => break,
                Pending => return Err(StoreFailure::InvalidPlan),
            };
            if !active() {
                // Definite refusal by this worker before the call.
                self.advance(&mut record, retry, &lease)?;
                break;
            }
            let result = match phase {
                Isolating => root.isolate(lease.guard(), base, &record.member),
                Erasing => root.erase(lease.guard(), base, &record.member),
                _ => return Err(StoreFailure::InvalidPlan),
            };
            match result {
                Ok(()) => acknowledged = phase == Erasing,
                Err(StoreFailure::Busy) => {
                    self.advance(&mut record, retry, &lease)?;
                    break;
                }
                // Inspect the durable grant on another turn. No second call.
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }

    fn advance<F: DeletionFiles>(
        &self,
        record: &mut DeletionRecord,
        phase: DeletionPhase,
        lease: &DrainLease<F>,
    ) -> Result<(), StoreFailure> {
        let plan = DeletionPlan::cleanup(record, phase)?;
        let next = plan.next().clone();
        self.store.commit_cleanup(self.history, plan, lease)?;
        *record = next;
        Ok(())
    }
}
