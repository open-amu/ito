//! Reloading a torrent does not grant a writer. An old task can acquire
//! one identity only under the same scope and managed root as its claim.

use super::{Files, LAYOUT_SLOT_BYTES, SourceAdmissionError};
use crate::ServiceError;
use ito_domain::{ManifestId, TaskId};
use ito_ports::{
    acceptance::Scope,
    files::{FileRoot, FileStore, MAX_SLOTS},
    sources::{MAX_METAINFO_BYTES, MetainfoBytes, MetainfoLayout, MetainfoPlan},
    store::StoreFailure,
};

impl<S: FileStore, F: FileRoot> Files<'_, S, F> {
    /// Read names and progress under the same exclusive bulk-read budget
    /// as registration. One set of up to 8192 paths, at most 1024 bytes
    /// each, may be materialized at a time. The caller owns the result.
    pub fn file_listing(
        &self,
        scope: Scope,
        task: TaskId,
    ) -> Result<Option<ito_ports::sources::FileListing>, ServiceError> {
        self.check_scope(scope)?;
        let _permit = self
            .scheduler
            .ordinary(size_of::<ito_ports::sources::FileListing>())?;
        let _bytes = self.scheduler.metainfo(MAX_METAINFO_BYTES)?;
        Ok(self.store.file_listing(scope, task)?)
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
        let bytes = MAX_SLOTS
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
