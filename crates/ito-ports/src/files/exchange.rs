//! Replacing a picker must not leave a fallible path lookup between
//! native acceptance and the exchange of verified pins.

use super::FileId;
use crate::store::StoreFailure;
use alloc::boxed::Box;

/// A pending group of up to [super::MAX_TARGETS] payload pins. The driver
/// either transfers the entire group once or closes it. Drop abandons the
/// group without a final audit. The pins alone cannot authorize I/O.
pub trait ManagedPayload: Send + 'static {
    /// Require exactly these identities in canonical selection order.
    fn matches(&self, selected: &[FileId]) -> bool;

    /// Close an unused candidate before installation. Return
    /// the original pins to retry a sync after space exhaustion or an
    /// unfinished audit. Retry on that group or use [Self::close] on exit.
    /// None confirms release. The default always consumes the group.
    fn try_close_uninstalled(self) -> Result<Option<Self>, StoreFailure>
    where
        Self: Sized,
    {
        self.close()?;
        Ok(None)
    }

    /// Audit and release every pin, including on failure. Investigate audit
    /// failures before retrying with a newly authorized group.
    fn close(self) -> Result<(), StoreFailure>;
}

/// One granted selection may hold one candidate group while a file
/// audit is unavailable. Only its original owner can resume or cancel it.
#[must_use]
pub enum PayloadInstallation<P> {
    /// The candidate has never served I/O. Retry with these same pins
    /// or close them on cancellation. Do not repeat the priority change.
    Pending(P),
    /// The writer took the group. Priority readback is still required.
    Installed,
}

/// One candidate under the original writer's exclusive borrow. Resolve
/// it on the owner thread, with all payload transfers still fenced.
#[must_use]
pub enum PayloadExchange<'a, P> {
    /// No preparation support. Keep the original single grant and use
    /// [super::ManagedWrite::try_install_payloads] after native acceptance.
    Direct(P),
    /// No change. Keep this candidate for another audit or a stop.
    Pending(P),
    /// Sync of the original group ran out of space. Retain both groups
    /// for a fresh sync before changing the picker or accepting a stop.
    WaitingForSpace(P),
    /// The unused candidate closed and the original group is unchanged.
    Refused,
    /// Invoke once on native acceptance to swap the audited groups in
    /// memory. Dropping the operation releases the unused candidate and
    /// leaves the old group intact. No further file calls before the swap.
    Ready(Box<dyn FnOnce() + 'a>),
}
