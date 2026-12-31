//! Exclusive custody must survive the transition from an absent member
//! to a new stamped object. Neither snapshot alone authorizes a write.

use super::{DrainLease, FileRoot, Manifest, ProfileId, StoreFailure};
use crate::files::{ManagedRead, Payload};
use alloc::{sync::Arc, vec::Vec};

/// A drain that can replace absent named members of its own group.
/// Keep exclusive custody in the returned pins and release it on drop.
pub trait ReplaceMissing: Sized {
    /// Read-only proof covering the complete group, including retained files.
    type Pins: ManagedRead;

    /// Under the original lock, find renamed members first. Create only
    /// missing selected files, exclusively and with fresh physical tokens.
    fn replace_missing(
        self,
        base: &Manifest,
        selected: &[Payload],
        reserved: &[[u8; 32]],
    ) -> Result<(Self::Pins, Vec<Payload>), StoreFailure>;
}

/// The host retains up to MAX_TARGETS selected members and MAX_TARGETS
/// auxiliary pins until commit or cancellation. Drop releases exclusive
/// custody. Uncommitted objects never confer access.
///
/// ```
/// use ito_ports::files::{FileRoot, ReplaceMissing, ReplacementLease};
/// fn inspect<F: FileRoot>(lease: &ReplacementLease<F>) where F::Drain: ReplaceMissing {
///     let _ = lease.verified();
/// }
/// ```
///
/// ```compile_fail
/// use ito_ports::files::{FileRoot, ReplaceMissing, ReplacementLease};
/// fn forge<F: FileRoot>(lease: &mut ReplacementLease<F>) where F::Drain: ReplaceMissing {
///     lease.after.clear();
/// }
/// ```
#[must_use]
pub struct ReplacementLease<F: FileRoot>
where
    F::Drain: ReplaceMissing,
{
    profile: ProfileId,
    base: Arc<Manifest>,
    before: Vec<Payload>,
    after: Vec<Payload>,
    pins: <F::Drain as ReplaceMissing>::Pins,
}

impl<F: FileRoot> DrainLease<F>
where
    F::Drain: ReplaceMissing,
{
    /// After proving an explicit recheck on an unsent owner, convert this
    /// drain into pinned evidence without opening a gap for another writer.
    pub fn replace_missing(
        self,
        selected: Vec<Payload>,
        reserved: &[[u8; 32]],
    ) -> Result<ReplacementLease<F>, StoreFailure> {
        let (pins, after) = self
            ._drain
            .replace_missing(&self.manifest, &selected, reserved)?;
        Ok(ReplacementLease {
            profile: self.profile,
            base: self.manifest,
            before: selected,
            after,
            pins,
        })
    }
}

impl<F: FileRoot> ReplacementLease<F>
where
    F::Drain: ReplaceMissing,
{
    /// The exact original claim and resulting selected members, in file order.
    pub fn verified(&self) -> (ProfileId, &Arc<Manifest>, &[Payload], &[Payload]) {
        (self.profile, &self.base, &self.before, &self.after)
    }

    /// Repeat the physical audit before committing after a busy refusal.
    pub fn check_pins(&self) -> Result<(), StoreFailure> {
        self.pins.check_pins()
    }
}

/// The original group, selected identities and all reserved path digests.
pub type ReplacementFiles = (Manifest, Vec<Payload>, Vec<[u8; 32]>);

/// A voluntary check can recreate missing selected members only under
/// the exact unsent execution, an active grant and exclusive custody.
pub trait ReplacementStore {
    /// Return the current physical groups for the unchanged request.
    fn replacement_files(
        &self,
        scope: crate::acceptance::Scope,
        task: &ito_domain::Task,
    ) -> Result<ReplacementFiles, StoreFailure>;

    /// Reject lost physical pins with StalePlan, even during a grant
    /// change. Check the claim, request and current grant in the write
    /// transaction. A superseded authorization returns Unauthorized.
    fn replace_missing<F: FileRoot>(
        &self,
        scope: crate::acceptance::Scope,
        plan: crate::store::CommitPlan,
        lease: &ReplacementLease<F>,
    ) -> Result<(), StoreFailure>
    where
        F::Drain: ReplaceMissing;
}
