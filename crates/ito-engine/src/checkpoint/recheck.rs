//! Reuse the old picker only when the saved format and the original
//! content identity both justify skipping unrecorded pieces.

extern crate alloc;

use crate::PlanError;
use alloc::{vec, vec::Vec};
use ito_domain::{ByteRange, DomainError, PieceMap, Selection};
use ito_ports::{
    checkpoint::{Checkpoint, DriverFormat},
    sources::MetainfoStatus,
};

/// Select candidates for a task created without metainfo. Use [plan_recheck]
/// for managed tasks whose identity may have been supplied after upgrade.
pub fn recheck_candidates(
    saved: &Checkpoint,
    installed: &Selection,
    format: &DriverFormat,
) -> Result<Vec<bool>, PlanError> {
    plan_recheck(saved, installed, format, MetainfoStatus::Absent)
}

/// Reuse saved bits only with matching semantics. A new format or a
/// supplied legacy identity requires every selected piece to be checked.
/// The layout and file IDs must match. Candidates never prove possession.
pub fn plan_recheck(
    saved: &Checkpoint,
    installed: &Selection,
    format: &DriverFormat,
    metainfo: MetainfoStatus,
) -> Result<Vec<bool>, PlanError> {
    let manifest = installed.manifest();
    if saved.selection().manifest() != manifest {
        return Err(DomainError::ManifestChanged.into());
    }
    if saved.selection().files() != installed.files() {
        return Err(DomainError::InvalidSelection.into());
    }
    let scan_all = match metainfo {
        MetainfoStatus::Supplied(_) => true,
        MetainfoStatus::Admitted(_) | MetainfoStatus::Absent => saved.format() != format,
        MetainfoStatus::Legacy => return Err(PlanError::OwnershipUnverified),
    };
    candidates(installed, (!scan_all).then_some(saved.verified()))
}

/// After retirement there may be no prior bitmap. Every distinct piece
/// touched by the current selection is a candidate, including boundaries.
pub fn plan_full_recheck(installed: &Selection) -> Result<Vec<bool>, PlanError> {
    candidates(installed, None)
}

fn candidates(installed: &Selection, previous: Option<&[bool]>) -> Result<Vec<bool>, PlanError> {
    let manifest = installed.manifest();
    let count = usize::try_from(manifest.piece_count()).map_err(|_| DomainError::RangeOverflow)?;
    if count > ito_ports::checkpoint::MAX_PIECES || previous.is_some_and(|bits| bits.len() != count)
    {
        return Err(DomainError::RangeOverflow.into());
    }
    let mut candidates = vec![false; count];
    for &file_id in installed.files() {
        let file = manifest.file(file_id)?;
        if file.length() == 0 {
            continue;
        }
        let range = PieceMap::new(file, ByteRange::new(0, file.length())?)?;
        for index in range.piece_indices() {
            let index = usize::try_from(index).map_err(|_| DomainError::RangeOverflow)?;
            candidates[index] = previous.is_none_or(|bits| bits[index]);
        }
    }
    Ok(candidates)
}
