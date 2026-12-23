//! A late credential attachment never reopens admission, mutates a
//! selection, changes the task projection or grants network access.

use super::{SourceAdmissionError, Sources, batch_bytes};
use crate::files::LAYOUT_SLOT_BYTES;
use ito_ports::{
    acceptance::Scope,
    files::FileRoot,
    sources::{
        MetadataAdmission, MetadataInput, MetadataPlan, MetadataStore, SealedMetadata, SourceError,
        SourceList,
    },
    store::StoreFailure,
};

impl<S: MetadataStore, F: FileRoot> Sources<'_, S, F> {
    /// Register the first nonempty set from independently verified outer
    /// metainfo. An info-only BEP 9 reply cannot supply these endpoints.
    /// After an uncertain commit repeat the identical input. A conflicting
    /// set cannot replace either the original admission or a prior supplement.
    pub fn supplement(
        &self,
        scope: Scope,
        input: MetadataInput,
        sources: &SourceList,
    ) -> Result<(), SourceAdmissionError> {
        let files = self.files;
        if scope.history() != files.history || files.root.profile() != scope.profile {
            return Err(StoreFailure::Unauthorized.into());
        }
        if sources
            .entries()
            .iter()
            .any(|entry| !entry.kind().in_metadata())
        {
            return Err(SourceError::Invalid.into());
        }
        let layout = input
            .manifest()
            .slot_count()
            .checked_mul(LAYOUT_SLOT_BYTES)
            .ok_or(StoreFailure::OutOfRange)?;
        let bytes = batch_bytes(sources)?
            .checked_add(layout)
            .and_then(|total| total.checked_add(size_of::<MetadataPlan>()))
            .ok_or(StoreFailure::OutOfRange)?;
        let _permit = files.scheduler.ordinary(bytes)?;
        let _admission = files.scheduler.begin_admission()?;
        let root = files.root.identity()?;
        let admission = files.store.prepare_metadata(scope, root, &input)?;
        let owner = input.owner(scope.profile);
        let manifest = input.manifest().manifest_id();
        let tag = self.vault.metadata_tag(owner, manifest, sources)?;
        let expected = match admission {
            MetadataAdmission::Replay => {
                let roles: Vec<_> = sources
                    .entries()
                    .iter()
                    .map(|e| (e.kind(), e.tier()))
                    .collect();
                return Ok(files
                    .store
                    .verify_metadata_replay(scope, root, &input, &tag, &roles)?);
            }
            MetadataAdmission::Fresh(task) => task,
        };
        let sealed = SealedMetadata::new(manifest, self.seal(owner, sources, tag)?)
            .ok_or(SourceError::ProtectionFailed)?;
        let plan = MetadataPlan::supplement(scope, root, expected, input, sealed)?;
        Ok(files.store.commit_metadata_sources(plan)?)
    }
}
