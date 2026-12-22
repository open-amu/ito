//! The vault is called after authentication and outside the writer. A key
//! failure must not create a directory, accept a task or enqueue a writer.

use ito_ports::{
    acceptance::{Admission, Receipt, Request, Scope},
    files::{FileRoot, Target},
    sources::{
        MAX_CIPHERTEXT_BYTES, MAX_SOURCE_BYTES, MAX_SOURCES, SealedEntry, SealedSources,
        SourceBinding, SourceContext, SourceError, SourceList, SourceStore, SourceVault,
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

/// A profile-specific key boundary for initial source admission. Obtain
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
    pub fn create(
        &self,
        request: Request,
        targets: &[Target],
        sources: &SourceList,
    ) -> Result<Receipt, SourceAdmissionError> {
        let files = self.files;
        let vault = self.vault;
        if sources.entries().is_empty() {
            return Err(SourceError::Invalid.into());
        }
        // A conflicting replay can return a larger archive than the new input.
        // Keep one full read or write plus the live input inside this permit.
        let extra = sources
            .entries()
            .len()
            .checked_mul(MAX_SOURCE_BYTES + size_of::<ito_ports::sources::SourceEntry>())
            .and_then(|input| {
                input.checked_add(MAX_SOURCES * (MAX_CIPHERTEXT_BYTES + size_of::<SealedEntry>()))
            })
            .ok_or(StoreFailure::OutOfRange)?;
        files.with_targets(request, targets, extra, |command, root| {
            let admission = files
                .store
                .prepare_sourced_files(request, root, targets.to_vec())?;
            let binding = |task| SourceBinding {
                profile: files.history.profile,
                task,
                source: command.download.source,
            };
            if let Admission::Replay(receipt) = admission {
                let owner = binding(receipt.task);
                let tag = vault.tag(owner, sources)?;
                return self.replay(request.scope, receipt, sources, owner, &tag);
            }
            let plan = files.plan(command, admission)?;
            let sealed = seal(binding(plan.next().execution().task), sources, vault)?;

            // A keychain prompt can outlive the grant or a competing create.
            // Resolve both before allocating any directory. Commit still
            // rechecks the reservation and claim after filesystem access.
            let current = files
                .store
                .prepare_sourced_files(request, root, targets.to_vec())?;
            if let Admission::Replay(receipt) = current {
                let owner = sealed.binding();
                let tag = *sealed.tag();
                drop(sealed);
                return self.replay(request.scope, receipt, sources, owner, &tag);
            }
            if files.plan(command, current)? != plan {
                return Err(StoreFailure::StalePlan.into());
            }
            let manifest = files.prepare_manifest(targets, root)?;
            Ok(files
                .store
                .commit_sourced_files(request, plan, manifest, sealed)?)
        })
    }

    fn replay(
        &self,
        scope: Scope,
        receipt: Receipt,
        sources: &SourceList,
        owner: SourceBinding,
        tag: &[u8; 32],
    ) -> Result<Receipt, SourceAdmissionError> {
        let stored = self
            .files
            .store
            .load_sources(scope, receipt.task)?
            .ok_or(StoreFailure::Corrupt)?;
        if stored.binding() != owner
            || stored.tag() != tag
            || stored
                .entries()
                .iter()
                .map(|e| (e.kind(), e.tier()))
                .ne(sources.entries().iter().map(|e| (e.kind(), e.tier())))
        {
            return Err(StoreFailure::RequestConflict.into());
        }
        Ok(receipt)
    }
}

fn seal(
    binding: SourceBinding,
    sources: &SourceList,
    vault: &dyn SourceVault,
) -> Result<SealedSources, SourceError> {
    let count = u16::try_from(sources.entries().len()).map_err(|_| SourceError::Limit)?;
    let tag = vault.tag(binding, sources)?;
    let mut entries = Vec::with_capacity(usize::from(count));
    for (ordinal, input) in (1..=count).zip(sources.entries()) {
        let kind = input.kind();
        let tier = input.tier();
        let context = SourceContext {
            binding,
            count,
            ordinal,
            kind,
            tier,
            tag,
        };
        let ciphertext = vault.seal(context, input.value())?;
        if ciphertext.len() > MAX_CIPHERTEXT_BYTES {
            return Err(SourceError::Limit);
        }
        let entry =
            SealedEntry::new(kind, tier, ciphertext).ok_or(SourceError::ProtectionFailed)?;
        entries.push(entry);
    }
    SealedSources::new(binding, tag, entries).ok_or(SourceError::ProtectionFailed)
}
