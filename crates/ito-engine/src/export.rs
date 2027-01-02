//! The two names must agree with the last durable publication phase.

#[cfg(test)]
mod tests;

use ito_ports::export::{ExportLocation, ExportPhase};

/// The only permitted next step after checking both names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportDecision {
    /// Require a fresh source grant and a successful publication commit.
    Issue,
    /// The recorded action succeeded. Record the observation without a send.
    Confirm,
    /// Deliver the fresh verification of an existing published copy.
    Readable,
    /// Keep every file, even an apparently unused staging copy.
    Conflict,
}

/// Absence of a reply, even with an intact staging file, grants no call.
pub fn reconcile_export(phase: ExportPhase, location: ExportLocation) -> ExportDecision {
    use ExportLocation as L;
    use ExportPhase as P;
    match (phase, location) {
        (P::Prepared, L::Prepared) => ExportDecision::Issue,
        (P::Publishing, L::Published) => ExportDecision::Confirm,
        (P::Published, L::Published) => ExportDecision::Readable,
        (P::Prepared, L::Published)
        | (P::Publishing | P::Published, L::Prepared)
        | (P::Prepared | P::Publishing | P::Published, L::Conflict) => ExportDecision::Conflict,
    }
}
