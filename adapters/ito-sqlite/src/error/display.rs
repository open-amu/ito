//! The local error chain retains diagnostics. Display must never format raw
//! database messages, paths, connection details or request values.

use std::fmt;

use super::{StoreError, StoreFailure};

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyExists => f.write_str("profile already exists"),
            Self::Missing => f.write_str("profile missing"),
            Self::AmbiguousHistory => f.write_str("ambiguous profile history"),
            Self::UnsupportedFormat => f.write_str("unsupported storage format"),
            Self::UnsupportedBuild => f.write_str("unsupported database build"),
            Self::WrongProfile => f.write_str("profile mismatch"),
            Self::Configuration => f.write_str("invalid database configuration"),
            Self::Database(_) => f.write_str("database operation failed without committing"),
            Self::Commit(_) | Self::OutcomeUnknown => StoreFailure::OutcomeUnknown.fmt(f),
            Self::Io(_) => f.write_str("local storage operation failed"),
            Self::Unauthorized => StoreFailure::Unauthorized.fmt(f),
            Self::WrongEpoch => StoreFailure::WrongEpoch.fmt(f),
            Self::CursorExpired => StoreFailure::CursorExpired.fmt(f),
            Self::RequestExpired => StoreFailure::RequestExpired.fmt(f),
            Self::ClockRegression => StoreFailure::ClockRegression.fmt(f),
            Self::RequestConflict => StoreFailure::RequestConflict.fmt(f),
            Self::QuotaExceeded => StoreFailure::QuotaExceeded.fmt(f),
            Self::StalePlan => StoreFailure::StalePlan.fmt(f),
            Self::InvalidPlan => StoreFailure::InvalidPlan.fmt(f),
            Self::UnmatchedEvidence => StoreFailure::UnmatchedEvidence.fmt(f),
            Self::UnmatchedBinding => StoreFailure::UnmatchedBinding.fmt(f),
            Self::RecoveryRequired => StoreFailure::RecoveryRequired.fmt(f),
            Self::OutOfRange => StoreFailure::OutOfRange.fmt(f),
            Self::Busy => StoreFailure::Busy.fmt(f),
            Self::Closed => StoreFailure::Closed.fmt(f),
            Self::Corrupt => StoreFailure::Corrupt.fmt(f),
        }
    }
}
