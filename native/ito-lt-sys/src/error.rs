//! Native failures must distinguish local rejection from an uncertain native outcome.

use core::fmt;

use super::VersionError;

/// Recovery instructions for an operation on the local bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeError {
    /// Replace the native build before opening a session. Nothing was started.
    Version(VersionError),
    /// Correct the input, limit or request identity. The request did not run.
    Invalid,
    /// The session is closed or the read ID has expired. Use a fresh ID
    /// for an authorized read or reopen a closed session.
    Stale,
    /// No request was accepted. Free a session slot or drain outstanding alerts before retrying.
    Busy,
    /// A piece comparison failed or a suspect piece submission was rejected.
    /// Discard these bytes. With a live picker, pause and reset it before recovery.
    PieceRecheckRequired,
    /// Native progress is uncertain. Drain available alerts, reconcile and close.
    Failed,
    /// The bridge broke its contract. Discard this stream and check the build before retrying.
    Protocol,
}

impl From<VersionError> for NativeError {
    fn from(error: VersionError) -> Self {
        Self::Version(error)
    }
}

impl fmt::Display for NativeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Version(error) => return error.fmt(f),
            Self::Invalid => "invalid native request",
            Self::Stale => "stale native session or read request",
            Self::Busy => "native capacity unavailable",
            Self::PieceRecheckRequired => "piece readback requires rechecking",
            Self::Failed => "native operation failed",
            Self::Protocol => "invalid native response",
        })
    }
}

impl core::error::Error for NativeError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Version(error) => Some(error),
            Self::Invalid
            | Self::Stale
            | Self::Busy
            | Self::PieceRecheckRequired
            | Self::Failed
            | Self::Protocol => None,
        }
    }
}
