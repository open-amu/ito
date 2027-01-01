//! Preparation and publication need live authority. Only a matching
//! observation can settle an issued rename.

use super::CommitPlan;
use crate::{
    export::{ExportPhase, ExportRecord, ExportSource},
    playback::PlaybackGrant,
    store::{History, StoreFailure},
};

/// Inspection cannot grant a rename. The writer resolves the complete
/// grant again before admitting either preparation or publication.
///
/// ```
/// use ito_ports::export::ExportPlan;
/// fn inspect(plan: &ExportPlan) { let _ = plan.write().grant(); }
/// ```
/// ```compile_fail
/// use ito_ports::export::ExportGuard;
/// let _ = ExportGuard(None);
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportGuard(Option<PlaybackGrant>);

impl ExportGuard {
    /// A missing grant permits recording a past observation only.
    pub fn grant(&self) -> Option<PlaybackGrant> {
        self.0
    }
}

impl CommitPlan<ExportRecord, ExportGuard> {
    /// Insert one preparation only while the destination key is absent.
    pub fn prepare_export(
        record: ExportRecord,
        grant: PlaybackGrant,
    ) -> Result<Self, StoreFailure> {
        check_source(&record, grant)?;
        Ok(Self {
            expected: None,
            next: record,
            write: ExportGuard(Some(grant)),
        })
    }

    /// Acquire the only right to attempt this rename.
    pub fn publish_export(
        current: &ExportRecord,
        grant: PlaybackGrant,
    ) -> Result<Self, StoreFailure> {
        check_source(current, grant)?;
        let next = ExportRecord {
            phase: ExportPhase::Publishing,
            ..current.clone()
        };
        Ok(Self::update(current, next, ExportGuard(Some(grant))))
    }

    /// Record a matching destination after the staging name disappeared.
    pub fn confirm_export(current: &ExportRecord) -> Result<Self, StoreFailure> {
        if current.phase != ExportPhase::Publishing || !valid(current) {
            return Err(StoreFailure::InvalidPlan);
        }
        let next = ExportRecord {
            phase: ExportPhase::Published,
            ..current.clone()
        };
        Ok(Self::update(current, next, ExportGuard(None)))
    }

    /// Compare the entire predecessor and, for a new action, the physical
    /// source checked under the grant in this transaction.
    pub fn matches(
        &self,
        history: History,
        current: Option<&ExportRecord>,
        source: Option<&ExportSource>,
    ) -> bool {
        self.next.history == history
            && self.expected() == current
            && self.write.grant().map(|_| &self.next.source) == source
    }
}

fn valid(record: &ExportRecord) -> bool {
    record.proof.inode != 0
        && record.proof.token != record.source.identity
        && record.proof.length == record.source.length
}

fn check_source(record: &ExportRecord, grant: PlaybackGrant) -> Result<(), StoreFailure> {
    let source = &record.source;
    if record.phase != ExportPhase::Prepared
        || !valid(record)
        || source.task != grant.execution().task
        || source.control_version != grant.control_version
        || source.file != grant.file.file_id()
        || source.length != grant.file.length()
        || grant.file.manifest_id() != grant.selection.manifest_id
    {
        return Err(StoreFailure::InvalidPlan);
    }
    Ok(())
}
