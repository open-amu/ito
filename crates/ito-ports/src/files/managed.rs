//! A disk worker owns verified descriptors. It can transfer pins between
//! threads, but cannot manufacture a path or obtain a second write lease.

use super::FileId;
use crate::store::StoreFailure;

/// A pending group of up to [super::MAX_TARGETS] payload pins. The driver
/// either transfers the entire group once or closes it. Drop abandons the
/// group without a final audit. The pins alone cannot authorize I/O.
pub trait ManagedPayload: Send + 'static {
    /// Require exactly these identities in canonical selection order.
    fn matches(&self, selected: &[FileId]) -> bool;

    /// Close a candidate superseded by a stop before installation. Return
    /// the original pins only if a fresh audit is needed after successful
    /// sync. Retry on that group or consume it with [Self::close] on exit.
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

/// The original writer has synced and released every remaining descriptor.
/// This result cannot substitute for a stopped driver or an exclusive drain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClosedGroup {
    /// The ordinary final group audit succeeded.
    Verified,
    /// The registered container is absent under the verified root and lease.
    /// Only removal and retirement without a seal can use this result.
    MissingContainer,
    /// A member is absent from the verified original folder. All remaining
    /// pins passed their audits. Only removal or unsealed retirement may proceed.
    MissingMember,
    /// A name or link count failed the final audit under the verified
    /// root and group lease. Proves neither absence nor file identity.
    /// Only removal or unsealed retirement may proceed.
    ChangedPaths,
}

/// Final audit of one writer after native transfer has stopped. Only
/// the owner may retry it. No data access is authorized by this result.
#[must_use]
pub enum GroupClosure<W> {
    /// Keep the original pins and lease until another audit. Repeat
    /// [ManagedWrite::try_close_for_retirement] on this writer only.
    /// Dropping it abandons the audit without proof of closure.
    Pending(W),
    /// All pins are gone. Check the audit before claiming a seal.
    Closed(ClosedGroup),
}

/// A single writer owns up to [super::MAX_TARGETS] base descriptors and one
/// selected group until explicit close. Drop abandons both without reporting
/// flush errors. Only the original pins transfer bytes, synchronously.
/// Early writeback may flush one independently verified handle at a time.
/// Drain it before a full flush, switching groups or retiring the writer.
/// A failed early flush requires inspection before reusing the files.
///
/// Transfers must be nonempty with an exclusive end representable by i64.
/// A failed read clears the entire destination. An uncertain write requires
/// invalidating coverage and inspecting the file before retry. The caller
/// owns logical bounds, coverage, hash verification and client read access.
pub trait ManagedWrite: Send + 'static {
    /// The only group transferable to this kind of writer.
    type Payload: ManagedPayload;

    /// Number of actual base pins, excluding the separate payload group.
    fn base_count(&self) -> usize;

    /// Whether this zero-based base ordinal is pinned for boundary bytes.
    fn has_boundary(&self, index: usize) -> bool;

    /// Local descriptor custody only. Also fence pending transfers and
    /// outstanding jobs before reporting a restored writer clean.
    fn has_payloads(&self) -> bool;

    /// Audit the original base and installed group without I/O on their
    /// contents. Failure withholds automatic replacement of an interrupted
    /// writer. Retry on the original pins or explicitly retire the writer.
    /// By default an adapter supplies no such evidence.
    fn check_pins(&self) -> Result<(), StoreFailure> {
        Err(StoreFailure::Unauthorized)
    }

    /// Replace the entire selection under the same exclusive writer lock.
    /// Stop transfers first. A failure must leave no selection installed.
    fn install_payloads(&mut self, payloads: Self::Payload) -> Result<(), StoreFailure>;

    /// Attempt the exchange under the existing writer lock. Keep all
    /// transfers fenced while pending. The previous pins may remain with
    /// this writer for audit until success or close. The default consumes
    /// the candidate in one attempt. Never retry an uncertain sync.
    fn try_install_payloads(
        &mut self,
        payloads: Self::Payload,
    ) -> Result<PayloadInstallation<Self::Payload>, StoreFailure> {
        self.install_payloads(payloads)?;
        Ok(PayloadInstallation::Installed)
    }

    /// Revoke all payload access and retain the base. Inspect uncertain
    /// flushes before claiming the previous selection is safely retired.
    fn detach_payloads(&mut self) -> Result<(), StoreFailure>;

    /// Read exactly from an installed file at a file-relative offset.
    fn read_payload_at(
        &mut self,
        file_id: FileId,
        offset: u64,
        bytes: &mut [u8],
    ) -> Result<(), StoreFailure>;

    /// Write exactly to an installed file at a file-relative offset.
    fn write_payload_at(
        &mut self,
        file_id: FileId,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), StoreFailure>;

    /// Read exactly from a verified boundary file at its physical offset.
    fn read_boundary_at(
        &mut self,
        index: usize,
        offset: u64,
        bytes: &mut [u8],
    ) -> Result<(), StoreFailure>;

    /// Write exactly to a verified boundary file at its physical offset.
    fn write_boundary_at(
        &mut self,
        index: usize,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), StoreFailure>;

    /// Sync the original descriptors for a native flush request, including
    /// a temporary pause. Never grants further I/O or checkpoint authority.
    /// Under the verified root and group lease the original pins can
    /// still sync after a path change. Fail on any sync or lease error.
    /// The next transfer must verify its paths again.
    fn sync_pins(&mut self) -> Result<(), StoreFailure> {
        self.flush()
    }

    /// Flush and audit all pins without releasing them. A failed flush
    /// cannot establish durable coverage for a checkpoint. An unavailable
    /// audit may be retried on the same paused writer. Report an uncertain
    /// sync as OutcomeUnknown, never as an unavailable path.
    fn flush(&mut self) -> Result<(), StoreFailure>;

    /// Close after native retirement. Only an unavailable audit after
    /// successful sync and writeback shutdown may return the original
    /// writer for another turn. All other errors are final. The default
    /// implementation consumes the group in one step.
    fn try_close_for_retirement(self) -> Result<GroupClosure<Self>, StoreFailure>
    where
        Self: Sized,
    {
        self.close_for_retirement().map(GroupClosure::Closed)
    }

    /// Give up every handle. Distinguish missing or changed names only
    /// under the original root and group lease, after syncing all pins.
    /// A failed sync, writeback join or lease check must remain an error.
    /// By default, detach the selection before closing the base and return
    /// the first failure after attempting both operations.
    fn close_for_retirement(mut self) -> Result<ClosedGroup, StoreFailure>
    where
        Self: Sized,
    {
        let detached = if self.has_payloads() {
            self.detach_payloads()
        } else {
            Ok(())
        };
        detached.and(self.close()).map(|()| ClosedGroup::Verified)
    }

    /// Flush and release both groups even on failure. Inspect errors before
    /// reporting a clean stop.
    fn close(self) -> Result<(), StoreFailure>;
}
