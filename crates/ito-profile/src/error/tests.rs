//! Compare guidance across the storage, service, worker and driver paths.
//! An outstanding inspection must never turn into permission to send.

use super::*;
use crate::{DomainError, PlanError, TrackerError};
use ito_engine::playback::PlaybackLimit;

#[test]
fn wrapped_and_converted_storage_failures_preserve_the_same_next_step() {
    use ErrorAction::*;
    use StoreFailure::*;

    for (cause, next) in [
        (Unauthorized, CheckAccess),
        (WrongEpoch, CheckHistory),
        (RequestExpired, Refresh),
        (CursorExpired, Refresh),
        (ClockRegression, CheckClock),
        (RequestConflict, CheckTaskId),
        (QuotaExceeded, FreeCapacity),
        (StalePlan, Refresh),
        (InvalidPlan, Inspect),
        (UnmatchedEvidence, ResolveOutcome),
        (UnmatchedBinding, ResolveOutcome),
        (UnmatchedReply, ResolveOutcome),
        (RecoveryRequired, VerifyRestore),
        (PieceRecheckRequired { piece_index: 1 }, Recheck),
        (OutOfRange, CheckLimits),
        (Busy, RetryLater),
        (Closed, ReopenHandle),
        (Full, FreeSpace),
        (OutputFull, FreeSpaceAndRecheck),
        (Corrupt, Inspect),
        (Unavailable, VerifyFiles),
        (OutcomeUnknown, ResolveOutcome),
    ] {
        for error in [
            ProfileError::from(cause),
            ProfileError::Service(ServiceError::Storage(cause)),
            ProfileError::Worker(WorkerError::Storage(cause)),
            ProfileError::Driver(DriverError::Storage(cause)),
            ProfileError::from(WorkerError::from(cause)),
            ProfileError::from(DriverError::Storage(cause)),
            ProfileError::from(SourceAdmissionError::Service(ServiceError::Storage(cause))),
        ] {
            assert_eq!(error.action(), next, "{error:?}");
            if cause == OutcomeUnknown {
                assert_eq!(error.to_string(), "operation outcome needs verification");
            }
            if cause == OutputFull {
                assert_eq!(error.to_string(), "output full with uncertain data");
            }
        }
    }
}

#[test]
fn workers_and_direct_calls_agree_on_what_the_caller_can_change() {
    use ErrorAction::*;
    for (cause, next) in [
        (PlanError::TaskAlreadyExists, CheckTaskId),
        (PlanError::TaskNotFound, Refresh),
        (PlanError::OutputOccupied, VerifyFiles),
        (PlanError::OwnershipUnverified, VerifyFiles),
        (PlanError::UnmatchedBinding, ResolveOutcome),
        (
            PlanError::PlaybackLimit(PlaybackLimit::WindowBytes),
            CheckLimits,
        ),
        (
            PlanError::PlaybackLimit(PlaybackLimit::WindowPieces),
            CheckLimits,
        ),
        (
            PlanError::PlaybackLimit(PlaybackLimit::PieceBytes),
            CheckLimits,
        ),
        (
            PlanError::PlaybackLimit(PlaybackLimit::PieceIndex),
            CheckLimits,
        ),
        (DomainError::TaskMismatch.into(), CorrectInput),
        (DomainError::StaleExecution.into(), Refresh),
        (DomainError::AlreadyRemoved.into(), Refresh),
        (DomainError::UnchangedIntent.into(), Refresh),
        (DomainError::InvalidIntentHistory.into(), Inspect),
        (DomainError::NotReady.into(), Wait),
        (DomainError::InvalidManifest.into(), CorrectInput),
        (DomainError::ManifestChanged.into(), Refresh),
        (DomainError::InvalidRange.into(), CorrectInput),
        (DomainError::InvalidSharingGoal.into(), CorrectInput),
        (DomainError::StaleSample.into(), Refresh),
        (DomainError::CounterOverflow.into(), Inspect),
        (DomainError::InvalidSharingHistory.into(), Inspect),
        (DomainError::SelectionConflict.into(), Refresh),
        (DomainError::InvalidSelection.into(), CorrectInput),
        (DomainError::UnconfirmedSelection.into(), Wait),
        (DomainError::VersionExhausted.into(), Inspect),
        (DomainError::UnexpectedAttempt.into(), ResolveOutcome),
        (DomainError::RangeOverflow.into(), CheckLimits),
    ] {
        let worker = ProfileError::from(WorkerError::Planning(cause));
        let service = ProfileError::from(ServiceError::Planning(cause));
        assert_eq!(worker.action(), next, "{cause:?}");
        assert_eq!(service.action(), next, "{cause:?}");
    }
    for (cause, next) in [
        (DriverError::Pending, Wait),
        (DriverError::Closed, VerifyExit),
        (DriverError::Unauthorized, CheckAccess),
        (DriverError::Invalid, CorrectInput),
        (DriverError::Native, Inspect),
    ] {
        assert_eq!(ProfileError::from(cause).action(), next);
    }
}

#[test]
fn a_lost_reply_or_an_oversized_report_keeps_the_original_inspection_obligation() {
    use crate::{
        Attempt, Binding, BindingId, CreateAttempt, Execution, ExecutionId, Generation, History,
        InstanceEpoch, InstanceId, ProfileId, Session, StoreEpoch, TaskId,
    };
    use ito_ports::control::{Action, ActionKind};

    let session = Session {
        instance: InstanceId::new(1).expect("instance"),
        epoch: InstanceEpoch::new(1).expect("epoch"),
    };
    let task = TaskId::new(1).expect("task");
    let binding = Binding {
        id: BindingId::new(1).expect("binding"),
        attempt: CreateAttempt {
            execution: Execution {
                task,
                id: ExecutionId::new(1).expect("execution"),
                generation: Generation::new(1).expect("generation"),
                session,
            },
            number: Attempt::new(1).expect("attempt"),
        },
    };
    let action = Action {
        history: History {
            profile: ProfileId::new(1).expect("profile"),
            epoch: StoreEpoch::new(1).expect("history"),
        },
        binding,
        kind: ActionKind::Stop,
        id: std::num::NonZeroU64::MIN,
        legacy_stop_attempt: None,
    };
    for cause in [
        StoreFailure::OutcomeUnknown,
        StoreFailure::Busy,
        StoreFailure::Closed,
    ] {
        let error = ProfileError::from(WorkerError::RetryInspection { action, cause });
        assert_eq!(error.action(), ErrorAction::ResolveOutcome);
        assert_eq!(
            error,
            ProfileError::Worker(WorkerError::RetryInspection { action, cause })
        );
    }
    let selection = ito_domain::SelectionKey {
        manifest_id: ito_domain::ManifestId::new(1).expect("manifest"),
        selection_version: ito_domain::SelectionVersion::INITIAL,
    };
    for error in [
        WorkerError::SelectionReportTooLarge {
            action: Box::new(Action {
                kind: ActionKind::Select(selection),
                ..action
            }),
            actual: 3,
            limit: 2,
        },
        WorkerError::StopReportTooLarge {
            action: Box::new(action),
            actual: 3,
            limit: 2,
        },
        WorkerError::UnmatchedReply,
        WorkerError::UnmatchedEvidence,
    ] {
        assert_eq!(
            ProfileError::from(error).action(),
            ErrorAction::ResolveOutcome
        );
    }
    for (error, next) in [
        (WorkerError::CheckpointMissing(task), ErrorAction::Inspect),
        (
            WorkerError::PayloadPinUnavailable { binding, selection },
            ErrorAction::VerifyFiles,
        ),
        (
            WorkerError::DriverNotBuilt(session),
            ErrorAction::VerifyExit,
        ),
        (
            WorkerError::IncompatibleCheckpoint(session),
            ErrorAction::Inspect,
        ),
        (
            WorkerError::CheckpointRecheckRequired(binding),
            ErrorAction::Recheck,
        ),
        (
            WorkerError::MetainfoUnconfirmed(task),
            ErrorAction::VerifyFiles,
        ),
    ] {
        assert_eq!(ProfileError::from(error).action(), next);
    }
}

#[test]
fn discovery_errors_separate_platform_repair_from_waiting_on_the_existing_route() {
    use ErrorAction::*;
    use TrackerError::*;
    for (cause, next) in [
        (Invalid, CorrectInput),
        (Forbidden, ConfigureNetwork),
        (Cancelled, ConfigureNetwork),
        (KeyUnavailable, UnlockKeys),
        (TrustUnavailable, CheckTrust),
        (Busy, Wait),
        (RouteUnavailable, Wait),
        (Unavailable, Wait),
        (ConnectTimeout, Wait),
        (Timeout, Wait),
        (Limit, CheckLimits),
        (Rejected, Wait),
        (Malformed, Wait),
    ] {
        assert_eq!(
            ProfileError::from(WorkerError::Tracker(cause)).action(),
            next
        );
    }
}
