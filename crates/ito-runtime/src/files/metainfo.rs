//! Reloading a torrent does not grant a writer. An old task can acquire
//! one identity only under the same scope and managed root as its claim.

use super::{Files, LAYOUT_SLOT_BYTES, SourceAdmissionError};
use crate::ServiceError;
use ito_domain::{ManifestId, TaskId};
use ito_ports::{
    acceptance::Scope,
    files::{FileRoot, FileStore, PayloadRoot},
    sources::{MAX_METAINFO_BYTES, MetainfoBytes, MetainfoLayout, MetainfoPlan},
    store::StoreFailure,
};

/// Verified spellings in slot order. Only allocated files have an entry.
/// A missing object has no usable path, even if another file took its name.
pub type LocatedFiles = ito_ports::sources::FileListing<Vec<(ito_domain::FileId, Option<String>)>>;

impl<S: FileStore, F: FileRoot> Files<'_, S, F> {
    /// Read names and progress under the same exclusive bulk-read budget
    /// as registration. Only one complete layout can be enumerated at a time. The caller owns the result.
    pub fn file_listing(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> Result<Option<LocatedFiles>, ServiceError>
    where
        F: PayloadRoot,
    {
        self.check_scope(scope)?;
        let _permit = self
            .scheduler
            .ordinary(size_of::<ito_ports::sources::FileListing>())?;
        let _bytes = self.scheduler.metainfo(MAX_METAINFO_BYTES)?;
        let Some(list) = self.store.file_listing(scope, task)? else {
            return Ok(None);
        };
        let locations = if let Some((base, mut allocated)) = list.locations {
            // A reserved spelling grants no read authority. Until storage
            // confirms the first inode there is no missing file to report.
            allocated.retain(|member| {
                member
                    .saved
                    .as_ref()
                    .is_none_or(|file| file.inode.is_some())
            });
            let paths = self.root.locate(&base, &allocated)?;
            if paths.len() != allocated.len() {
                return Err(StoreFailure::InvalidPlan.into());
            }
            // A competing release can win before acquisition of the guard.
            // Validate visibility after the last directory lookup too.
            let Some(current) = self.store.task(scope, task)? else {
                return Ok(None);
            };
            if current.is_released() {
                return Err(StoreFailure::Busy.into());
            }
            allocated
                .into_iter()
                .map(|p| p.file_id)
                .zip(paths)
                .collect()
        } else {
            Vec::new()
        };
        Ok(Some(LocatedFiles {
            task: list.task,
            files: list.files,
            selected: list.selected,
            locations,
        }))
    }

    /// Load one live task's verified envelope under the current grant.
    /// Missing or released bytes yield None. The caller owns the returned
    /// copy. Retry Busy after another admission or load finishes.
    pub fn load_metainfo(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> Result<Option<MetainfoBytes>, ServiceError> {
        self.check_scope(scope)?;
        let _permit = self
            .scheduler
            .ordinary(size_of::<(TaskId, MetainfoBytes)>())?;
        let _bytes = self.scheduler.metainfo(MAX_METAINFO_BYTES)?;
        Ok(self.store.load_metainfo(scope, task)?)
    }

    /// Reload only the routing-free input for an exact, live registration.
    /// The host can do this without renewing an absent client's grant.
    /// Retry Busy later and discard a stale execution before retrying.
    pub fn registration_metainfo(
        &self,
        owner: ito_domain::Execution,
    ) -> Result<Option<MetainfoBytes>, ServiceError> {
        if self.root.profile() != self.history.profile {
            return Err(StoreFailure::Unauthorized.into());
        }
        let _permit = self.scheduler.ordinary(size_of::<MetainfoBytes>())?;
        let _bytes = self.scheduler.metainfo(MAX_METAINFO_BYTES)?;
        Ok(self.store.registration_metainfo(self.history, owner)?)
    }

    /// Attach one trusted extraction to an upgraded task using the original
    /// manifest ID. Retry the same input on an unknown result. An accepted
    /// attachment cannot be replaced and grants no writer or transfer.
    pub fn supply_metainfo(
        &self,
        scope: Scope,
        task: TaskId,
        manifest: ManifestId,
        input: &dyn MetainfoLayout,
    ) -> Result<(), SourceAdmissionError> {
        self.check_scope(scope)?;
        // Charge before asking the extractor to materialize a full layout.
        let bytes = super::ENVELOPE_TOKENS
            .checked_mul(LAYOUT_SLOT_BYTES)
            .and_then(|size| size.checked_add(size_of::<MetainfoPlan>()))
            .ok_or(StoreFailure::OutOfRange)?;
        let _permit = self.scheduler.ordinary(bytes)?;
        let _bytes = self.scheduler.metainfo(MAX_METAINFO_BYTES)?;
        let _admission = self.scheduler.begin_admission()?;
        let expected = self
            .store
            .task(scope, task)?
            .ok_or(StoreFailure::Unauthorized)?;
        let (metainfo, layout) = input.for_manifest(manifest)?;
        if layout.manifest_id() != manifest {
            return Err(StoreFailure::InvalidPlan.into());
        }
        let plan = MetainfoPlan::supply_metainfo(
            scope,
            self.root.identity()?,
            expected,
            layout,
            metainfo,
        )?;
        Ok(self.store.supply_metainfo(plan)?)
    }

    fn check_scope(&self, scope: Scope) -> Result<(), StoreFailure> {
        if scope.history() != self.history || self.root.profile() != self.history.profile {
            return Err(StoreFailure::Unauthorized);
        }
        Ok(())
    }
}
