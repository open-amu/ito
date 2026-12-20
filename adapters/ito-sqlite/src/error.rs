//! Keep SQLite and filesystem diagnostics local while preserving the commit outcome.

use std::{error::Error, fmt, io, num::TryFromIntError};

use ito_ports::store::StoreFailure;
use rusqlite::ErrorCode;

/// Adapter failures retain their original source for local diagnosis. The
/// service receives only a stable, path-free classification.
#[derive(Debug)]
pub enum StoreError {
    /// The file or its contents fail a durable invariant.
    Corrupt,
    /// This schema is outside the supported migration range.
    UnsupportedFormat,
    /// A pre-partitioned store has restored history with potentially reused
    /// task and delivery identities. Automatic migration cannot disambiguate it.
    AmbiguousHistory,
    /// SQLite does not meet the required runtime baseline.
    UnsupportedBuild,
    /// The selected history is not the expected one.
    WrongEpoch,
    /// The file belongs to another profile.
    WrongProfile,
    /// The input falls outside the positive SQLite integer range.
    OutOfRange,
    /// A required database setting could not be established.
    Configuration,
    /// Creation would replace existing data.
    AlreadyExists,
    /// An expected database is missing.
    Missing,
    /// Preconditions no longer hold. No part of this transaction committed.
    StalePlan,
    /// The principal no longer has the required permission.
    Unauthorized,
    /// An accepted key was used with different arguments.
    RequestConflict,
    /// The principal has reached its limit for pending identities or held outputs.
    QuotaExceeded,
    /// The request window is absent or outside its lifetime.
    RequestExpired,
    /// The host clock predates issuance of an existing request window.
    ClockRegression,
    /// A plan is incompatible with its commit entry point, command or proof.
    InvalidPlan,
    /// The host supplied evidence for an attempt with no matching create.
    /// Keep the observation separate from the current execution's projection.
    UnmatchedEvidence,
    /// The control target no longer matches a registered binding. Reload
    /// the task before selecting an action for a verified writer.
    UnmatchedBinding,
    /// The profile is awaiting an independent post-restore inventory.
    RecoveryRequired,
    /// Another owner or a full writer queue prevents admission.
    Busy,
    /// The writer has been closed.
    Closed,
    /// A native operation failed before commit or the transaction rolled back.
    Database(rusqlite::Error),
    /// A local file or thread operation failed.
    Io(io::Error),
    /// The commit outcome could not be established.
    Commit(rusqlite::Error),
    /// The writer terminated while a submitted job was in flight.
    OutcomeUnknown,
}

impl StoreError {
    pub(crate) fn at_commit(error: rusqlite::Error, rolled_back: bool) -> Self {
        // Even a familiar code can arrive after a successful COMMIT. Require
        // a witnessed rollback, and leave ambiguous I/O failures unresolved.
        if rolled_back
            && matches!(
                error.sqlite_error_code(),
                Some(
                    ErrorCode::DiskFull
                        | ErrorCode::DatabaseBusy
                        | ErrorCode::DatabaseLocked
                        | ErrorCode::ConstraintViolation
                )
            )
        {
            Self::Database(error)
        } else {
            Self::Commit(error)
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        match error {
            rusqlite::Error::ToSqlConversionFailure(ref source)
                if source.is::<TryFromIntError>() =>
            {
                Self::OutOfRange
            }
            rusqlite::Error::IntegralValueOutOfRange(..)
            | rusqlite::Error::InvalidColumnType(..) => Self::Corrupt,
            other => Self::Database(other),
        }
    }
}

impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<TryFromIntError> for StoreError {
    fn from(_: TryFromIntError) -> Self {
        Self::OutOfRange
    }
}

impl From<StoreError> for StoreFailure {
    fn from(value: StoreError) -> Self {
        use StoreError as E;
        match value {
            E::Database(e) if e.sqlite_error_code() == Some(ErrorCode::DiskFull) => Self::Full,
            E::Database(e)
                if matches!(
                    e.sqlite_error_code(),
                    Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
                ) =>
            {
                Self::Busy
            }
            E::StalePlan => Self::StalePlan,
            E::Unauthorized | E::WrongProfile => Self::Unauthorized,
            E::RequestExpired => Self::RequestExpired,
            E::ClockRegression => Self::ClockRegression,
            E::RequestConflict => Self::RequestConflict,
            E::QuotaExceeded => Self::QuotaExceeded,
            E::WrongEpoch => Self::WrongEpoch,
            E::InvalidPlan => Self::InvalidPlan,
            E::UnmatchedEvidence => Self::UnmatchedEvidence,
            E::UnmatchedBinding => Self::UnmatchedBinding,
            E::RecoveryRequired => Self::RecoveryRequired,
            E::OutOfRange => Self::OutOfRange,
            E::Closed => Self::Closed,
            E::Busy => Self::Busy,
            E::Corrupt => Self::Corrupt,
            E::Commit(_) | E::OutcomeUnknown => Self::OutcomeUnknown,
            E::Io(_)
            | E::Database(_)
            | E::AlreadyExists
            | E::Missing
            | E::AmbiguousHistory
            | E::UnsupportedFormat
            | E::UnsupportedBuild
            | E::Configuration => Self::Unavailable,
        }
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(_) => f.write_str("SQLite operation failed without committing"),
            Self::Commit(_) => f.write_str("SQLite commit outcome unknown"),
            Self::Io(e) => write!(f, "local storage I/O failure ({:?})", e.kind()),
            other => write!(f, "SQLite store error ({other:?})"),
        }
    }
}

impl Error for StoreError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Database(e) | Self::Commit(e) => Some(e),
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}
