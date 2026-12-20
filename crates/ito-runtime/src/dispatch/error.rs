//! A blocked or uncorrelated delivery is distinct from a backend rejection.

use std::{error::Error, fmt};

use ito_domain::Session;
use ito_engine::PlanError;
use ito_ports::store::StoreFailure;

/// Stable outcomes for host scheduling and diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeliveryError {
    /// The original backend session is unavailable. Never reroute automatically.
    DriverNotBuilt(Session),
    /// The storage history was restored and has not been independently surveyed.
    RecoveryRequired,
    /// A notification could not be attributed to the indicated lifetime.
    UnmatchedEvidence,
    /// The task is not eligible for the requested transition.
    Planning(PlanError),
    /// The store did not confirm the requested operation.
    Storage(StoreFailure),
}

impl From<StoreFailure> for DeliveryError {
    fn from(value: StoreFailure) -> Self {
        match value {
            StoreFailure::UnmatchedEvidence => Self::UnmatchedEvidence,
            StoreFailure::RecoveryRequired => Self::RecoveryRequired,
            other => Self::Storage(other),
        }
    }
}

impl From<PlanError> for DeliveryError {
    fn from(value: PlanError) -> Self {
        Self::Planning(value)
    }
}

impl fmt::Display for DeliveryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DriverNotBuilt(_) => f.write_str("original driver session unavailable"),
            Self::RecoveryRequired => f.write_str("restored profile requires inventory"),
            Self::UnmatchedEvidence => f.write_str("unmatched delivery evidence"),
            Self::Planning(e) => e.fmt(f),
            Self::Storage(e) => e.fmt(f),
        }
    }
}

impl Error for DeliveryError {}
