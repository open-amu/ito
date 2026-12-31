//! A reservation can change when another admission wins. Only the
//! credentials bound to the winning task can prove an identical retry.

use super::{SourceAdmissionError, Sources};
use ito_ports::{
    acceptance::{Receipt, Scope},
    files::FileRoot,
    sources::{SealedSources, SourceBinding, SourceError, SourceList, SourceStore},
};

impl<S: SourceStore, F: FileRoot> Sources<'_, S, F> {
    pub(in crate::files) fn seal(
        &self,
        owner: SourceBinding,
        sources: &SourceList,
        tag: [u8; 32],
    ) -> Result<SealedSources, SourceError> {
        let sealed = self.vault.seal_sources(owner, sources, tag)?;
        if sealed.binding() != owner
            || sealed.tag() != &tag
            || !sealed
                .entries()
                .iter()
                .map(|e| (e.kind(), e.tier()))
                .eq(sources.entries().iter().map(|e| (e.kind(), e.tier())))
        {
            return Err(SourceError::ProtectionFailed);
        }
        Ok(sealed)
    }

    pub(in crate::files) fn replay(
        &self,
        scope: Scope,
        receipt: Receipt,
        sources: &SourceList,
        reserved: SourceBinding,
        tag: [u8; 32],
    ) -> Result<Receipt, SourceAdmissionError> {
        // An intervening claim retires all reservations for its output.
        // A matching receipt can therefore own a different task ID.
        let owner = SourceBinding {
            task: receipt.task,
            ..reserved
        };
        let tag = if owner == reserved {
            tag
        } else {
            self.vault.tag(owner, sources)?
        };
        let roles: Vec<_> = sources
            .entries()
            .iter()
            .map(|e| (e.kind(), e.tier()))
            .collect();
        self.files
            .store
            .verify_source_replay(scope, owner, &tag, &roles)?;
        Ok(receipt)
    }
}
