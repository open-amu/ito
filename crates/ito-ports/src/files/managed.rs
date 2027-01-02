//! A disk worker owns verified descriptors. It can transfer pins between
//! threads, but cannot manufacture a path or obtain a second write lease.

use super::{FileId, ManagedPayload, PayloadExchange, PayloadInstallation};
use crate::store::StoreFailure;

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
    /// Keep the original pins and lease through a space shortage or pending audit. Repeat
    /// [ManagedWrite::try_close_for_retirement] on this writer only.
    /// Dropping it abandons the audit without proof of closure.
    Pending(W),
    /// All pins are gone. Check the audit before claiming a seal.
    Closed(ClosedGroup),
}

/// A writer holds the directory guard through close. Base and selected files
/// share a window of at most [super::OPEN_FILES] hot descriptors. Reopen only
/// after checking identity, ownership and link count. Sync before eviction.
/// A failed sync keeps the handle. Drop abandons unreported flush errors.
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

    /// Number of base members, including closed ones, excluding the payload group.
    fn base_count(&self) -> usize;

    /// Whether this zero-based base ordinal is pinned for boundary bytes.
    fn has_boundary(&self, index: usize) -> bool;

    /// Whether a payload selection is installed. A failed detach or sync may
    /// retain handles until retirement without granting transfer authority.
    /// Also fence pending transfers and jobs before reporting a clean writer.
    fn has_payloads(&self) -> bool;

    /// Audit the original base and installed group without I/O on their
    /// contents. Failure withholds automatic replacement of an interrupted
    /// writer. Retry on the original pins or explicitly retire the writer.
    /// A restart verifier also needs this evidence to distinguish a
    /// short read from a missing root. The default refuses the audit
    /// and leaves an unavailable candidate for a later turn.
    fn check_pins(&self) -> Result<(), StoreFailure> {
        Err(StoreFailure::Unauthorized)
    }

    /// After a path refusal, does the original root or group lock
    /// itself still need verification? If so, keep the same pins and
    /// retry the audit later. False is the default for adapters that
    /// cannot distinguish the lease from the members. Neither answer
    /// can authorize a transfer, a checkpoint or a release.
    fn is_lease_pending(&self) -> bool {
        false
    }

    /// Replace the entire selection under the same exclusive writer lock.
    /// Stop transfers first. A failure must leave no selection installed.
    fn install_payloads(&mut self, payloads: Self::Payload) -> Result<(), StoreFailure>;

    /// Before changing a picker, prepare an immediate group exchange.
    /// Keep the original group intact through refusal or cancellation.
    /// Retry a pending audit or a sync delayed by space exhaustion.
    /// A sync with an unknown cause requires investigation.
    /// Adapters without this capability use their existing installation.
    fn prepare_exchange(
        &mut self,
        payloads: Self::Payload,
    ) -> Result<PayloadExchange<'_, Self::Payload>, StoreFailure> {
        Ok(PayloadExchange::Direct(payloads))
    }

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

    /// Discard a cached path check for this payload before reading a
    /// retained piece. The next transfer still needs the original pin.
    /// Adapters without cached checks have nothing to discard.
    fn invalidate_payload_audit(&mut self, _file_id: FileId) {}

    /// Discard the boundary pin's cached path check on the same terms
    /// as [Self::invalidate_payload_audit]. No ownership changes.
    fn invalidate_boundary_audit(&mut self, _index: usize) {}

    /// Read EOF, checking identity at the original name if reopening. A
    /// reservation without a created file has length zero. Audit the group
    /// before declaring a missing piece. None requires a read. On error keep the cursor.
    fn payload_length(&self, _file_id: FileId) -> Result<Option<u64>, StoreFailure> {
        Ok(None)
    }

    /// Inspect a boundary descriptor under the same audit and retry
    /// conditions as [Self::payload_length]. Sparse holes count toward EOF.
    fn boundary_length(&self, _index: usize) -> Result<Option<u64>, StoreFailure> {
        Ok(None)
    }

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
    /// The next transfer must verify its paths again. Busy or Unavailable
    /// may defer a lease audit. Report space exhaustion as OutputFull
    /// and other uncertain syncs as OutcomeUnknown.
    fn sync_pins(&mut self) -> Result<(), StoreFailure> {
        self.flush()
    }

    /// Audit the directory and every member written since the last seal,
    /// including evicted and early-synced members. Sync outstanding writes.
    /// Keep the single-link guard on all held descriptors. Full membership
    /// audits remain mandatory on pause, check_pins and retirement.
    /// A failed flush cannot establish durable coverage for a checkpoint. An unavailable
    /// audit may be retried on the same paused writer. Report uncertain
    /// syncs as for [Self::sync_pins], never as an unavailable path.
    fn flush(&mut self) -> Result<(), StoreFailure>;

    /// Close after native retirement. With writeback joined, a pending
    /// audit or OutputFull can retain the original pins for a fresh
    /// sync and audit. Other errors are final. The default consumes them.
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
