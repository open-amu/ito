//! Planning failures cannot grant permission to change the store or call a driver.

use core::fmt;
use ito_domain::DomainError;

/// Planning failures have no side effects. Correlated conflicts produce a
/// quarantine plan so storage can persist them with the task projection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlanError {
    /// The proposed task key already has a history, including a tombstone.
    TaskAlreadyExists,
    /// No task exists for the requested change.
    TaskNotFound,
    /// The requested managed output is reserved.
    OutputOccupied,
    /// No evidence of the required ownership was available.
    OwnershipUnverified,
    /// Control facts do not identify the requested writer lifetime.
    UnmatchedBinding,
    /// The requested playback range cannot fit even on an idle engine.
    PlaybackLimit(crate::playback::PlaybackLimit),
    /// The proposed change violates a domain rule.
    Domain(DomainError),
}

impl From<DomainError> for PlanError {
    fn from(error: DomainError) -> Self {
        Self::Domain(error)
    }
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TaskAlreadyExists => f.write_str("task identifier already in use"),
            Self::TaskNotFound => f.write_str("task not found"),
            Self::OutputOccupied => f.write_str("output already reserved"),
            Self::OwnershipUnverified => f.write_str("required ownership could not be verified"),
            Self::UnmatchedBinding => f.write_str("control facts identify a different binding"),
            Self::PlaybackLimit(limit) => f.write_str(match limit {
                crate::playback::PlaybackLimit::WindowBytes => {
                    "requested playback window is too large"
                }
                crate::playback::PlaybackLimit::WindowPieces => {
                    "too many pieces in playback window"
                }
                crate::playback::PlaybackLimit::PieceBytes => "native piece is too large",
                crate::playback::PlaybackLimit::PieceIndex => "native piece index is out of range",
            }),
            Self::Domain(error) => write!(f, "domain rule violated: {error}"),
        }
    }
}

impl core::error::Error for PlanError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Domain(error) => Some(error),
            _ => None,
        }
    }
}
