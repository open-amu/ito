//! Preserve local driver failure classes at the storage port boundary.

use ito_lt_sys::NativeError;
use ito_ports::store::StoreFailure;

/// Local supervision failure. Never translate a failed observation into
/// proof that a previously issued action did not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverError {
    /// The owner stopped. Reconcile the binding before replacing the session.
    Closed,
    /// Resolve the original session, history, binding or confirmed selection.
    Unauthorized,
    /// Correct the metadata, block length or request budget before retrying.
    Invalid,
    /// Registration needs a free slot. In a live session, pump or inspect before retrying.
    Pending,
    /// A native call failed or the ABI disagrees. Retire the session.
    Native,
    /// A physical operation failed. Check the original group before recovery.
    Storage(StoreFailure),
}

impl From<NativeError> for DriverError {
    fn from(value: NativeError) -> Self {
        match value {
            NativeError::Invalid => Self::Invalid,
            NativeError::Busy => Self::Pending,
            NativeError::Stale => Self::Closed,
            // Piece operations map the recheck signal with their original index.
            // No other native operation may produce it.
            NativeError::PieceRecheckRequired
            | NativeError::Failed
            | NativeError::Protocol
            | NativeError::Version(_) => Self::Native,
        }
    }
}

pub(super) fn failure(error: DriverError) -> StoreFailure {
    match error {
        DriverError::Closed => StoreFailure::Closed,
        DriverError::Unauthorized => StoreFailure::Unauthorized,
        DriverError::Invalid => StoreFailure::OutOfRange,
        DriverError::Pending => StoreFailure::Busy,
        DriverError::Native => StoreFailure::Unavailable,
        DriverError::Storage(cause) => cause,
    }
}
