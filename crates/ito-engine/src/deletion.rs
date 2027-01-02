//! Decide from both names under exclusive custody. Lost replies never authorize another call.

#[cfg(test)]
mod tests;

use ito_ports::deletion::{DeletionLocation, DeletionPhase};

/// Decide one transition. `acknowledged` is the positive reply to this
/// exact erase, held through a fresh observation under the same drain.
/// An interrupted call can never supply it, even if both names are absent.
pub fn reconcile_deletion(
    phase: DeletionPhase,
    location: DeletionLocation,
    acknowledged: bool,
) -> Option<DeletionPhase> {
    use DeletionLocation as L;
    use DeletionPhase::*;
    match (phase, location) {
        (Pending, L::Original) => Some(Isolating),
        (Isolating, L::Isolated) => Some(Isolated),
        (Isolated, L::Isolated) => Some(Erasing),
        (Erasing, L::Absent) if acknowledged => Some(Removed),
        (Erasing, L::Absent) => Some(Unknown),
        (Pending, L::Isolated | L::Absent | L::Conflict)
        | (Isolating | Isolated, L::Original | L::Absent | L::Conflict)
        | (Erasing, L::Original | L::Isolated | L::Conflict) => Some(Skipped),
        (Removed | Skipped | Unknown, _) => None,
    }
}
