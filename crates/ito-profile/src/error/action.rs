//! A call may surface the same refusal through different layers. Keep
//! that decision in one place and distinguish an outstanding inspection.

use super::{
    DriverError, ErrorAction, ProfileError, ServiceError, SourceError, StoreFailure, WorkerError,
};
use ito_domain::DomainError;
use ito_engine::{PlanError, playback::PlaybackLimit};
use ito_ports::network::TrackerError;

impl ProfileError {
    /// Return the next step without inspecting mutable task or profile state.
    /// The original error retains the evidence and any conflicting version.
    pub fn action(&self) -> ErrorAction {
        match self {
            Self::Storage(error) | Self::Service(ServiceError::Storage(error)) => storage(*error),
            Self::Service(ServiceError::Planning(error)) => planning(*error),
            Self::Worker(error) => worker(error),
            Self::Source(error) => match error {
                SourceError::Invalid => ErrorAction::CorrectInput,
                SourceError::Limit => ErrorAction::CheckLimits,
                SourceError::KeyUnavailable => ErrorAction::UnlockKeys,
                SourceError::ProtectionFailed => ErrorAction::Inspect,
            },
            Self::Driver(error) => match error {
                DriverError::Storage(cause) => storage(*cause),
                DriverError::Pending => ErrorAction::Wait,
                DriverError::Invalid => ErrorAction::CorrectInput,
                DriverError::Unauthorized => ErrorAction::CheckAccess,
                DriverError::Closed => ErrorAction::VerifyExit,
                DriverError::Native => ErrorAction::Inspect,
            },
            Self::UnsupportedNetwork(_) => ErrorAction::ConfigureNetwork,
            Self::UnsupportedSharing => ErrorAction::CorrectInput,
            Self::UnsupportedLayout => ErrorAction::NewProfile,
            Self::Missing | Self::Timeout => ErrorAction::Refresh,
            Self::ReaderClosed => ErrorAction::ReopenHandle,
            Self::Cancelled => ErrorAction::Stop,
            Self::Closed | Self::Thread => ErrorAction::ReopenProfile,
        }
    }
}

fn storage(error: StoreFailure) -> ErrorAction {
    use StoreFailure::*;
    match error {
        Unauthorized => ErrorAction::CheckAccess,
        WrongEpoch => ErrorAction::CheckHistory,
        RequestExpired | CursorExpired | StalePlan => ErrorAction::Refresh,
        ClockRegression => ErrorAction::CheckClock,
        RequestConflict => ErrorAction::CheckTaskId,
        QuotaExceeded => ErrorAction::FreeCapacity,
        InvalidPlan | Corrupt => ErrorAction::Inspect,
        UnmatchedEvidence | UnmatchedBinding | UnmatchedReply | OutcomeUnknown => {
            ErrorAction::ResolveOutcome
        }
        RecoveryRequired => ErrorAction::VerifyRestore,
        PieceRecheckRequired { .. } => ErrorAction::Recheck,
        OutOfRange => ErrorAction::CheckLimits,
        Busy => ErrorAction::RetryLater,
        // A disconnected stream can report closure on an otherwise open profile.
        Closed => ErrorAction::ReopenHandle,
        Full => ErrorAction::FreeSpace,
        OutputFull => ErrorAction::FreeSpaceAndRecheck,
        Unavailable => ErrorAction::VerifyFiles,
    }
}

fn planning(error: PlanError) -> ErrorAction {
    use PlaybackLimit::*;
    match error {
        PlanError::TaskAlreadyExists => ErrorAction::CheckTaskId,
        PlanError::TaskNotFound => ErrorAction::Refresh,
        PlanError::OutputOccupied | PlanError::OwnershipUnverified => ErrorAction::VerifyFiles,
        PlanError::UnmatchedBinding => ErrorAction::ResolveOutcome,
        PlanError::PlaybackLimit(WindowBytes | WindowPieces | PieceBytes | PieceIndex) => {
            ErrorAction::CheckLimits
        }
        PlanError::Domain(error) => domain(error),
    }
}

fn domain(error: DomainError) -> ErrorAction {
    use DomainError::*;
    match error {
        TaskMismatch | InvalidManifest | InvalidSelection | InvalidRange | InvalidSharingGoal => {
            ErrorAction::CorrectInput
        }
        VersionConflict { .. }
        | StaleExecution
        | AlreadyRemoved
        | UnchangedIntent
        | ManifestChanged
        | SelectionConflict
        | StaleSample => ErrorAction::Refresh,
        NotReady | UnconfirmedSelection => ErrorAction::Wait,
        UnexpectedAttempt => ErrorAction::ResolveOutcome,
        RangeOverflow => ErrorAction::CheckLimits,
        InvalidIntentHistory | InvalidSharingHistory | VersionExhausted | CounterOverflow => {
            ErrorAction::Inspect
        }
    }
}

fn worker(error: &WorkerError) -> ErrorAction {
    use WorkerError::*;
    match error {
        Tracker(error) => tracker(*error),
        DriverNotBuilt(_) => ErrorAction::VerifyExit,
        CheckpointMissing(_) | IncompatibleCheckpoint(_) => ErrorAction::Inspect,
        MetainfoUnconfirmed(_) | PayloadPinUnavailable { .. } => ErrorAction::VerifyFiles,
        CheckpointRecheckRequired(_) => ErrorAction::Recheck,
        RecoveryRequired => ErrorAction::VerifyRestore,
        // Even Busy inside an inspection cannot authorize another send.
        UnmatchedEvidence
        | UnmatchedReply
        | RetryInspection { .. }
        | StopReportTooLarge { .. }
        | SelectionReportTooLarge { .. } => ErrorAction::ResolveOutcome,
        Planning(error) => planning(*error),
        Storage(error) => storage(*error),
    }
}

fn tracker(error: TrackerError) -> ErrorAction {
    use TrackerError::*;
    match error {
        Invalid => ErrorAction::CorrectInput,
        Forbidden | Cancelled => ErrorAction::ConfigureNetwork,
        KeyUnavailable => ErrorAction::UnlockKeys,
        TrustUnavailable => ErrorAction::CheckTrust,
        Limit => ErrorAction::CheckLimits,
        Busy | RouteUnavailable | Unavailable | ConnectTimeout | Timeout | Rejected | Malformed => {
            ErrorAction::Wait
        }
    }
}
