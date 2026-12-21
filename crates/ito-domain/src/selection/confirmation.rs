//! A priority reply, a verified piece set and permission to read are separate
//! observations. No backend completion flag can stand in for the first two.

use super::{Selection, SelectionVersion};
use crate::{ByteRange, FileId, FileManifest, FileSpan, ManifestId, PieceMap, TransitionError};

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
    ) -> Result<ConfirmedSelection<'_>, TransitionError> {
        self.check_request(current.manifest_id(), observed)?;
        if self.priorities(current)? != enabled {
            return Err(TransitionError::UnconfirmedSelection);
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
    pub fn file(&self, file_id: FileId) -> Result<FileSpan, TransitionError> {
        if self
            .0
            .files()
            .binary_search_by_key(&file_id.get(), |key| key.get())
            .is_err()
        {
            return Err(TransitionError::InvalidSelection);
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
    ) -> Result<Completion, TransitionError> {
        self.0.check_request(manifest_id, observed)?;
        if self.0.manifest.piece_count() != verified.len() as u64 {
            return Err(TransitionError::UnconfirmedSelection);
        }
        if verified.iter().all(|&bit| bit) {
            return Ok(Completion::AllVerified);
        }
        for &file_id in self.0.files() {
            let file = self.0.manifest.file(file_id)?;
            if file.length() == 0 {
                continue;
            }
            let map = PieceMap::new(file, ByteRange::new(0, file.length())?)?;
            // The full bitmap length already proved each piece index fits usize.
            if map.piece_indices().any(|piece| !verified[piece as usize]) {
                return Ok(Completion::Incomplete);
            }
        }
        Ok(Completion::WantedOnly)
    }
}
