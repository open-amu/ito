//! Only planning and storage failures cross the client boundary.

use std::{error::Error, fmt};

use ito_engine::PlanError;
use ito_ports::store::StoreFailure;

/// A rejected plan has no effects. If the storage outcome is unknown, look
/// up the original receipt before deciding whether to repeat the request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServiceError {
    /// The command is inconsistent with current facts.
    Planning(PlanError),
    /// Authorization, replay or durable storage failed.
    Storage(StoreFailure),
}

impl From<PlanError> for ServiceError {
    fn from(error: PlanError) -> Self {
        Self::Planning(error)
    }
}

impl From<StoreFailure> for ServiceError {
    fn from(error: StoreFailure) -> Self {
        Self::Storage(error)
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Planning(error) => write!(f, "planning failed: {error}"),
            Self::Storage(error) => error.fmt(f),
        }
    }
}

impl Error for ServiceError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Planning(error) => Some(error),
            Self::Storage(error) => Some(error),
        }
    }
}
