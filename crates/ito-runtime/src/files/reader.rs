//! Recheck authorization and ownership after pinning, and before each read.
//! Expiry prevents more reads but never stands in for closing the descriptor.

use std::io::Read;

use ito_domain::{Creation, Desired, TaskId};
use ito_ports::{
    acceptance::Scope,
    clock::Clock,
    files::{FileRoot, FileStore, ReadHandle},
    store::{Claim, StoreFailure},
};

use super::{Files, group_bytes};
use crate::{ServiceError, scheduler::Permit};

fn check_read(store: &impl FileStore, scope: Scope, task: TaskId) -> Result<(), StoreFailure> {
    let current = store.task(scope, task)?.ok_or(StoreFailure::Unauthorized)?;
    if current.desired() == Desired::Removed
        || current.is_frozen()
        || !matches!(current.creation(), Creation::Bound(..))
    {
        return Err(StoreFailure::Unauthorized);
    }
    let facts = store
        .delivery_snapshot(scope.history(), task)?
        .ok_or(StoreFailure::Unauthorized)?;
    if facts.recovery_required || facts.task != current || facts.claim != Claim::held_by(&current) {
        return Err(StoreFailure::StalePlan);
    }
    Ok(())
}

/// One caller owns a non-clonable local payload reader for at most 30 seconds
/// of access. Its profile slot remains charged until close or synchronous drop.
/// This is a host file lease, not a verified-media or remote playback API.
#[must_use]
pub struct ReadLease<'a, S, H> {
    reader: H,
    store: &'a S,
    clock: &'a (dyn Clock + Sync),
    lifetime: Lifetime,
    scope: Scope,
    task: TaskId,
    permit: Permit,
}

impl<'a, S: FileStore, F: FileRoot> Files<'a, S, F> {
    /// Open a payload by its ordinal in this task's immutable group. A read
    /// begun before removal keeps the drain lock until the caller closes it.
    pub fn reader(
        &self,
        scope: Scope,
        task: TaskId,
        index: usize,
    ) -> Result<ReadLease<'a, S, F::Reader>, ServiceError> {
        if scope.history() != self.history || self.root.profile() != self.history.profile {
            return Err(StoreFailure::Unauthorized.into());
        }
        let mut permit = self.scheduler.ordinary(size_of::<TaskId>())?;
        check_read(self.store, scope, task)?;
        permit.charge(group_bytes(self.store.target_count(self.history, task)?)?)?;
        let manifest = self.store.manifest(self.history, task)?;
        let reader = self.root.reader(&manifest, index)?;
        check_read(self.store, scope, task)?;
        let issued = self.clock.now();
        if issued == 0 {
            return Err(StoreFailure::ClockRegression.into());
        }
        Ok(ReadLease {
            reader,
            store: self.store,
            clock: self.clock,
            lifetime: Lifetime::Active {
                issued,
                last: issued,
            },
            scope,
            task,
            permit,
        })
    }
}

enum Lifetime {
    Active { issued: u64, last: u64 },
    Expired,
}

impl Lifetime {
    // A wall-clock correction must never restore elapsed lease time.
    fn advance(&mut self, now: u64) -> Result<(), StoreFailure> {
        let Self::Active { issued, last } = *self else {
            return Err(StoreFailure::Unauthorized);
        };
        if now < last {
            *self = Self::Expired;
            return Err(StoreFailure::ClockRegression);
        }
        if now - issued >= 30 {
            *self = Self::Expired;
            return Err(StoreFailure::Unauthorized);
        }
        *self = Self::Active { issued, last: now };
        Ok(())
    }
}

impl<S: FileStore, H: Read> ReadLease<'_, S, H> {
    /// Read sequentially under the original grant. Reopen after expiry.
    pub fn read(&mut self, buffer: &mut [u8]) -> Result<usize, ServiceError> {
        self.permit.check_open()?;
        self.lifetime.advance(self.clock.now())?;
        check_read(self.store, self.scope, self.task)?;
        self.reader
            .read(buffer)
            .map_err(|_| StoreFailure::Unavailable.into())
    }
}

impl<S, H: ReadHandle> ReadLease<'_, S, H> {
    /// End the lease and return the scheduler slot.
    pub fn close(self) -> Result<(), StoreFailure> {
        self.reader.close()
    }
}
