//! A registered torrent may have received pieces since its last seal.
//! Cover the full selection even on a direct restart from a matching seal.

extern crate alloc;

use crate::PlanError;
use alloc::vec::Vec;
use ito_domain::{DomainError, Selection};
use ito_ports::{
    checkpoint::{Checkpoint, DriverFormat},
    sources::MetainfoStatus,
};

/// Select candidates for a task without metainfo. Use [plan_recheck] for
/// any managed task with a registered content identity.
pub fn recheck_candidates(
    saved: &Checkpoint,
    installed: &Selection,
    format: &DriverFormat,
) -> Result<Vec<bool>, PlanError> {
    plan_recheck(saved, installed, format, MetainfoStatus::Absent)
}

/// Match the original layout and file IDs first. Only tasks without
/// metainfo and with unchanged piece semantics may restrict the scan
/// to saved candidates. The replacement must verify every candidate.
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
        MetainfoStatus::Admitted(_) | MetainfoStatus::Supplied(_) => true,
        MetainfoStatus::Absent => saved.format() != format,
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
