//! The vault is called after authentication and outside the writer. A key
//! failure must not create a directory, accept a task or enqueue a writer.

mod metadata;
mod replay;

use ito_ports::{
    acceptance::{Admission, Receipt, Request},
    files::{FileRoot, Target},
    sources::{
        MAX_CIPHERTEXT_BYTES, MAX_SOURCE_BYTES, MetainfoBytes, SealedEntry, SourceBinding,
        SourceError, SourceList, SourceStore, SourceVault,
    },
    store::StoreFailure,
};

use super::Files;
use crate::ServiceError;

/// Retain the distinction between a locked profile key and a failed command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceAdmissionError {
    /// Authorization, planning or storage failed.
    Service(ServiceError),
    /// Host credential protection failed. Never retry as a plain create.
    Sources(SourceError),
}

impl From<StoreFailure> for SourceAdmissionError {
    fn from(value: StoreFailure) -> Self {
        Self::Service(value.into())
    }
}
impl From<ServiceError> for SourceAdmissionError {
    fn from(value: ServiceError) -> Self {
        Self::Service(value)
    }
}
impl From<SourceError> for SourceAdmissionError {
    fn from(value: SourceError) -> Self {
        Self::Sources(value)
    }
}

/// A profile-specific key boundary for source admission. Obtain
/// one through [Files::sources] without changing ordinary file operations.
pub struct Sources<'a, S, F> {
    files: &'a Files<'a, S, F>,
    vault: &'a dyn SourceVault,
}

impl<S: SourceStore, F: FileRoot> Files<'_, S, F> {
    /// Select the profile vault before admitting any sensitive sources.
    pub fn sources<'a>(&'a self, vault: &'a dyn SourceVault) -> Sources<'a, S, F> {
        Sources { files: self, vault }
    }
}

impl<S: SourceStore, F: FileRoot> Sources<'_, S, F> {
    /// Bind a nonempty source list to the authenticated source version.
    /// Admission stores no plaintext and grants no network permissions.
    /// Replay requires the same ordered sources, even after release.
    /// Records deliberate absence. For torrents use [Self::create_with_metainfo].
    pub fn create(
        &self,
        request: Request,
        targets: &[Target],
        sources: &SourceList,
    ) -> Result<Receipt, SourceAdmissionError> {
        self.admit(request, targets, sources, None)
    }

    /// Commit encrypted sources and the extracted envelope with the same
    /// receipt. Replays must match both the source list and content identity.
    pub fn create_with_metainfo(
        &self,
        request: Request,
        targets: &[Target],
        sources: &SourceList,
        metainfo: &MetainfoBytes,
    ) -> Result<Receipt, SourceAdmissionError> {
        self.admit(request, targets, sources, Some(metainfo))
    }

    fn admit(
        &self,
        request: Request,
        targets: &[Target],
        sources: &SourceList,
        metainfo: Option<&MetainfoBytes>,
    ) -> Result<Receipt, SourceAdmissionError> {
        let files = self.files;
        let vault = self.vault;
        let extra = batch_bytes(sources)?;
        files.with_targets(
            request.clone(),
            targets,
            extra,
            metainfo,
            |command, root| {
                let prepare = || {
                    files.store.prepare_sourced_files(
                        request.clone(),
                        root,
                        targets.to_vec(),
                        metainfo.map(MetainfoBytes::content_id),
                    )
                };
                let admission = prepare()?;
                let binding = |task| SourceBinding {
                    profile: files.history.profile,
                    task,
                    source: command.download.source,
                };
                if let Admission::Replay(receipt) = admission {
                    let owner = binding(receipt.task);
                    let tag = vault.tag(owner, sources)?;
                    return self.replay(request.scope, receipt, sources, owner, tag);
                }
                let plan = files.plan(command, admission)?;
                let owner = binding(plan.next().execution().task);
                let tag = vault.tag(owner, sources)?;
                let sealed = self.seal(owner, sources, tag)?;

                // A keychain prompt can outlive the grant or a competing create.
                // Resolve both before allocating any directory. Commit still
                // rechecks the reservation and claim after filesystem access.
                let current = prepare()?;
                if let Admission::Replay(receipt) = current {
                    drop(sealed);
                    return self.replay(request.scope, receipt, sources, owner, tag);
                }
                if files.plan(command, current)? != plan {
                    return Err(StoreFailure::StalePlan.into());
                }
                let manifest = files.prepare_manifest(targets, root)?;
                match files.store.commit_sourced_files(
                    request.clone(),
                    plan,
                    manifest,
                    sealed,
                    metainfo.cloned(),
                ) {
                    Ok(receipt) => Ok(receipt),
                    Err(StoreFailure::RequestConflict) => {
                        // Another copy can win under a new reservation while the
                        // root prepares its group. Recheck the original command,
                        // root and targets once. Never retry a write here.
                        if let Admission::Replay(receipt) = prepare()?
                            && receipt.task != owner.task
                        {
                            return self.replay(request.scope, receipt, sources, owner, tag);
                        }
                        Err(StoreFailure::RequestConflict.into())
                    }
                    Err(error) => Err(error.into()),
                }
            },
        )
    }
}

// Charge the bounded input alongside its sealed representation. Replay
// reads only the ordered roles and the keyed tag.
pub(super) fn batch_bytes(sources: &SourceList) -> Result<usize, SourceAdmissionError> {
    if sources.entries().is_empty() {
        return Err(SourceError::Invalid.into());
    }
    sources
        .entries()
        .len()
        .checked_mul(
            MAX_SOURCE_BYTES
                + size_of::<ito_ports::sources::SourceEntry>()
                + MAX_CIPHERTEXT_BYTES
                + size_of::<SealedEntry>(),
        )
        .ok_or_else(|| StoreFailure::OutOfRange.into())
}
