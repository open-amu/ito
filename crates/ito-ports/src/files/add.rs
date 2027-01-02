//! An application key covers the first choice and intent, even after release.
//! The admission commits a pinned group and its sources with a single receipt.

use crate::{
    acceptance::{HostTaskId, Receipt, Request, Scope, WindowId},
    files::{FileIdentity, PayloadLease, PayloadRoot, SelectionInput, SelectionOrigin, Target},
    sharing::SharingIntent,
    sources::{MetainfoBytes, SealedSources, SourceBinding, SourceStore},
    store::{CommitPlan, StoreFailure},
};
use ito_domain::{LayoutEntry, SelectionVersion, Start};

/// Complete immutable addition. Untrusted layout or membership must be
/// refused before reserving a window or preparing any directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InitialSelection {
    /// Caller key in this principal's profile.
    pub host_task_id: HostTaskId,
    /// The initial pause is not a second command.
    pub start: Start,
    /// The original policy remains part of this receipt after a later edit.
    pub sharing: SharingIntent,
    /// Preserve an explicit list even when it names all payloads.
    pub all_files: bool,
    /// Initial members under the same verified manifest.
    pub input: SelectionInput,
    /// Extracted envelope with the complete, cleaned set of names.
    pub metainfo: MetainfoBytes,
}

impl InitialSelection {
    /// Check the complete native slot order, including gaps for padding.
    pub fn check(&self) -> Result<(), StoreFailure> {
        let choice = self.input.choice();
        let names = self.metainfo.names().ok_or(StoreFailure::InvalidPlan)?;
        if !self.sharing.managed()
            || self.input.origin() != SelectionOrigin::Metainfo(self.metainfo.content_id())
            || choice.selection_version() != SelectionVersion::INITIAL
            || (self.all_files && choice.files().len() != names.files().len())
        {
            return Err(StoreFailure::InvalidPlan);
        }
        let mut files = names.files().iter();
        for (i, slot) in choice.manifest().entries().into_iter().enumerate() {
            if let LayoutEntry::Payload { file_id, bytes } = slot {
                let file = files.next().ok_or(StoreFailure::InvalidPlan)?;
                if file.file_id != file_id || file.bytes != bytes || file_id.get() - 1 != i as u64 {
                    return Err(StoreFailure::InvalidPlan);
                }
            }
        }
        if files.next().is_some() {
            return Err(StoreFailure::InvalidPlan);
        }
        Ok(())
    }
}

/// File admission with an original application key. No added task is
/// visible without its receipt, metainfo, sources and selected files.
pub trait AddStore: SourceStore {
    /// Resolve an original addition under the current grant. The old
    /// receipt alone confers no authority on the current history.
    fn added(
        &self,
        scope: Scope,
        root: FileIdentity,
        targets: &[Target],
        initial: &InitialSelection,
        sourced: bool,
    ) -> Result<Option<(Receipt, SourceBinding)>, StoreFailure>;

    /// Hold one unfinished addition per principal under the exclusive
    /// metainfo permit. A new attempt replaces the abandoned reservation.
    /// Keep the previous window on a definite refusal if still current.
    fn add_window(
        &self,
        scope: Scope,
        previous: Option<WindowId>,
    ) -> Result<WindowId, StoreFailure>;

    /// Consume the creation reservation and all pinned members together.
    /// Look up the application key on a race or an uncertain result.
    fn commit_add<F: PayloadRoot>(
        &self,
        request: Request,
        plan: CommitPlan,
        sources: Option<SealedSources>,
        lease: &PayloadLease<F>,
    ) -> Result<Receipt, StoreFailure>;
}
