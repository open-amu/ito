//! A host can implement its providers and use the managed API without
//! importing the driver, domain, storage or port crates.
#![cfg(feature = "native")]

use ito_profile::{
    Completion, ControlVersion, DomainError, History, KeySlot, KeyStore, MAX_DNS_ANSWERS,
    NetworkCapabilities, NetworkCapability, NetworkLimits, NetworkSettings, PlanError,
    ProfileError, ProfileId, ProfileInventory, RecoverySurvey, Resolver, SecretKey, ServiceError,
    SourceError, SourceKind, SourceList, StoreEpoch, StoreFailure, TrackerError,
};
use std::net::Ipv4Addr;

struct Unavailable;

impl KeyStore for Unavailable {
    fn load(&self, _: ProfileId, _: KeySlot) -> Result<SecretKey, SourceError> {
        Err(SourceError::KeyUnavailable)
    }

    fn insert(&self, _: ProfileId, _: KeySlot, _: &SecretKey) -> Result<(), SourceError> {
        Err(SourceError::KeyUnavailable)
    }
}

impl Resolver for Unavailable {
    fn lookup(&self, _: &str, _: &mut [Ipv4Addr; MAX_DNS_ANSWERS]) -> Result<usize, TrackerError> {
        Err(TrackerError::Unavailable)
    }
}

impl RecoverySurvey for Unavailable {
    fn survey(&self, _: History) -> Option<ProfileInventory> {
        None
    }
}

#[test]
fn the_host_can_name_provider_errors_and_decline_an_incomplete_restore_survey() {
    let mut answers = [Ipv4Addr::UNSPECIFIED; MAX_DNS_ANSWERS];
    assert_eq!(
        Unavailable.lookup("invalid", &mut answers),
        Err(TrackerError::Unavailable)
    );
    let history = History {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(1).expect("history"),
    };
    assert!(matches!(
        Unavailable.load(history.profile, KeySlot::Replay),
        Err(SourceError::KeyUnavailable)
    ));
    assert!(Unavailable.survey(history).is_none());
}

#[test]
fn the_host_can_request_finite_limits_and_reject_an_invalid_tracker() {
    let limits = NetworkLimits::new(8, 65_536, 4_096).expect("positive limits");
    let capabilities = NetworkCapabilities::from([
        NetworkCapability::OutboundTcp,
        NetworkCapability::HttpsTracker,
    ]);
    let settings = NetworkSettings::new(capabilities, limits).expect("requested network");
    assert_eq!(settings.limits(), Some(limits));
    let mut sources = SourceList::new();
    assert_eq!(
        sources.push(SourceKind::Tracker, 0, ""),
        Err(SourceError::Invalid)
    );
}

#[test]
fn the_host_can_distinguish_missing_data_from_busy_and_conflicting_commands() {
    assert!(!Completion::Incomplete.wanted_complete());
    let busy = ProfileError::from(StoreFailure::Busy);
    assert_eq!(busy, ProfileError::Storage(StoreFailure::Busy));
    let expected = ControlVersion::INITIAL;
    let actual = ControlVersion::new(2).expect("new intent");
    let conflict = PlanError::Domain(DomainError::VersionConflict { expected, actual });
    assert!(matches!(
        ProfileError::from(ServiceError::Planning(conflict)),
        ProfileError::Service(ServiceError::Planning(PlanError::Domain(
            DomainError::VersionConflict { .. }
        )))
    ));
}

#[test]
fn the_host_can_report_a_live_writer_from_an_independent_restore_survey() {
    use ito_profile::{
        Attempt, Binding, BindingId, CreateAttempt, Execution, ExecutionId, Generation,
        InstanceEpoch, InstanceId, LiveWriter, OutputId, PayloadCustody, Session, TaskId,
    };

    let session = Session {
        instance: InstanceId::new(1).expect("instance"),
        epoch: InstanceEpoch::new(2).expect("session"),
    };
    let execution = Execution {
        task: TaskId::new(7).expect("task"),
        id: ExecutionId::new(3).expect("execution"),
        generation: Generation::new(1).expect("generation"),
        session,
    };
    let binding = Binding {
        attempt: CreateAttempt {
            execution,
            number: Attempt::new(1).expect("first"),
        },
        id: BindingId::new(11).expect("binding"),
    };
    let inventory = ProfileInventory {
        history: History {
            profile: ProfileId::new(1).expect("profile"),
            epoch: StoreEpoch::new(2).expect("restored"),
        },
        sessions: vec![session],
        writers: vec![LiveWriter {
            binding,
            output: OutputId::new(7).expect("output"),
            paused: true,
            payloads: PayloadCustody::Retained,
        }],
    };
    let observed = inventory.writers[0];
    assert!(
        inventory
            .sessions
            .contains(&observed.binding.attempt.execution.session)
    );
    assert!(observed.paused);
    assert_eq!(observed.payloads, PayloadCustody::Retained);
}
