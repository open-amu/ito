//! A priority reply, a verified piece set and permission to read are separate
//! observations. No backend completion flag can stand in for the first two.

use super::{Selection, SelectionVersion};
use crate::{DomainError, FileId, FileManifest, FileSpan, ManifestId};

/// A snapshot of an exact priority readback. Discard when the binding, the
/// selection or the manifest changes. This grants no file lease.
///
/// ```
/// use ito_domain::{ConfirmedSelection, Selection};
/// fn inspect<'a>(choice: &ConfirmedSelection<'a>) -> &'a Selection { choice.selection() }
/// ```
///
/// ```compile_fail
/// use ito_domain::{ConfirmedSelection, Selection};
/// fn inspect<'a>(choice: &ConfirmedSelection<'a>) -> &'a Selection { choice.selection() }
/// fn forge(choice: &Selection) -> ConfirmedSelection<'_> { ConfirmedSelection(choice) }
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfirmedSelection<'a>(&'a Selection);

impl Selection {
    /// Use only after a matching success reply from the binding. Supply all
    /// slots including padding. Missing or inconsistent evidence keeps the
    /// payload barrier closed until a fresh inspection succeeds.
    pub fn confirm(
        &self,
        current: &FileManifest,
        observed: SelectionVersion,
        enabled: &[bool],
    ) -> Result<ConfirmedSelection<'_>, DomainError> {
        self.check_request(current.manifest_id(), observed)?;
        if self.priorities(current)? != enabled {
            return Err(DomainError::UnconfirmedSelection);
        }
        Ok(ConfirmedSelection(self))
    }
}

/// Content verification alone cannot prove publication, readability or sharing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Completion {
    /// At least one requested piece is unverified.
    Incomplete,
    /// Every requested piece is verified but some content remains missing.
    WantedOnly,
    /// All pieces in this manifest are verified.
    AllVerified,
}

impl Completion {
    /// Whether every piece required by the current selection was verified.
    pub const fn wanted_complete(self) -> bool {
        match self {
            Self::Incomplete => false,
            Self::WantedOnly | Self::AllVerified => true,
        }
    }

    /// Whether the full content is verified independently of the selection.
    pub const fn all_verified(self) -> bool {
        match self {
            Self::Incomplete | Self::WantedOnly => false,
            Self::AllVerified => true,
        }
    }
}

impl<'a> ConfirmedSelection<'a> {
    /// The exact request matched by this observation.
    pub fn selection(&self) -> &'a Selection {
        self.0
    }

    /// Resolve only a selected payload. Callers still check access and visibility.
    pub fn file(&self, file_id: FileId) -> Result<FileSpan, DomainError> {
        if self
            .0
            .files()
            .binary_search_by_key(&file_id.get(), |key| key.get())
            .is_err()
        {
            return Err(DomainError::InvalidSelection);
        }
        self.0.manifest.file(file_id)
    }

    /// Use a complete piece bitmap from this exact observation. A shared
    /// boundary piece must be verified in full. Empty files require no pieces.
    pub fn completion(
        &self,
        manifest_id: ManifestId,
        observed: SelectionVersion,
        verified: &[bool],
    ) -> Result<Completion, DomainError> {
        Ok(self.progress(manifest_id, observed, verified)?.completion())
    }
}
