//! Normalized outcomes of a single create delivery.

use ito_domain::{Binding, CreateAttempt};

/// Evidence has already passed backend identity and provenance checks.
/// The planner still has to correlate it with the current task.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CreateEvidence {
    /// A timeout or interrupted call. Absence of a reply is not proof of absence.
    OutcomeUnknown(CreateAttempt),
    /// A unique matching binding, observed directly or during reconciliation.
    Bound(Binding),
}
