//! Reuse the old picker only when the saved format and the original
//! content identity both justify skipping unrecorded pieces.

extern crate alloc;

use crate::PlanError;
use alloc::vec::Vec;
use ito_domain::{DomainError, Selection};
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
    let mut wanted = installed.wanted_pieces(ito_ports::checkpoint::MAX_PIECES)?;
    if let Some(saved) = previous {
        if saved.len() != wanted.len() {
            return Err(DomainError::RangeOverflow.into());
        }
        for (candidate, &present) in wanted.iter_mut().zip(saved) {
            *candidate &= present;
        }
    }
    Ok(wanted)
}
