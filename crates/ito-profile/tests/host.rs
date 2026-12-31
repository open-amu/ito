//! A host can implement its providers and use the managed API without
//! importing the driver, domain, storage or port crates.
#![cfg(feature = "native")]

use ito_profile::{
    Completion, ControlVersion, DomainError, History, KeySlot, KeyStore, MAX_DNS_ANSWERS,
    NetworkCapabilities, NetworkCapability, NetworkLimits, NetworkSettings, PlanError,
    ProfileError, ProfileId, ProfileInventory, RecoverySurvey, Resolver, SecretKey, ServiceError,
    SourceError, StoreEpoch, StoreFailure, TrackerError,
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
    let invalid = b"d13:announce-listi1e4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    assert_eq!(
        ito_profile::Torrent::parse(invalid).err(),
        Some(ProfileError::Source(SourceError::Invalid))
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

#[test]
fn a_host_can_observe_the_same_task_view_in_a_full_list_and_in_changed_rows() {
    use ito_profile::{
        Activity, AddOptions, CreationStage, Discovery, Filter, HostTaskId, ListUpdate,
        ManagedProfile, PrincipalId, ProfileOptions, Projection, ShutdownState, TaskAction,
        TaskBlocker, TaskRange, TaskStatus, TaskView, Torrent, create_private_directory,
    };
    use std::time::Duration;

    let workspace = tempfile::tempdir().expect("profile");
    let db = workspace.path().join("db");
    let root = workspace.path().join("downloads");
    create_private_directory(&db).expect("database directory");
    create_private_directory(&root).expect("download directory");
    let profile =
        ManagedProfile::create(ProfileOptions::new(db.join("tasks.db"), root)).expect("profile");
    let app = profile
        .client(PrincipalId::new(1).expect("owner"))
        .expect("grant");
    let info = Torrent::parse(
        b"d4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:01234567890123456789ee",
    )
    .expect("one file");
    let list = app.subscribe(Filter::All).expect("subscribe");
    assert_eq!(
        list.next(Duration::ZERO),
        Ok(Some(ListUpdate::Full(Vec::new())))
    );
    let row = app
        .add(
            HostTaskId::from_bytes([1; 16]),
            &info,
            AddOptions::default().paused(),
        )
        .expect("create");
    let view: TaskView = app.task_view(row.task).expect("task");
    assert_eq!(view.title.as_deref(), Some("x"));
    let files = app.files(row.task).expect("payloads");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, "x");
    assert_eq!(files[0].bytes, 1);
    assert!(files[0].selected && files[0].saved_path.is_some());
    let record: Projection = view.record.clone();
    let status: TaskStatus = view.status;
    assert_eq!(record.creation, CreationStage::Ready);
    assert_eq!(record.control_version, row.control_version);
    assert_eq!(record.sequence, row.sequence);
    assert_eq!(record.completion(), None);
    assert_eq!(
        list.next(Duration::ZERO),
        Ok(Some(ListUpdate::Changed(vec![view.clone()])))
    );
    let task = app
        .subscribe(Filter::Task(row.task))
        .expect("subscribe to task");
    assert_eq!(
        task.next(Duration::ZERO),
        Ok(Some(ListUpdate::Full(vec![view])))
    );
    let before = TaskRange::new(None, Some(row.task)).expect("before the creation");
    let other = app.subscribe(Filter::Range(before)).expect("narrow range");
    assert_eq!(
        other.next(Duration::ZERO),
        Ok(Some(ListUpdate::Full(Vec::new())))
    );
    assert_eq!(status.activity, Activity::Idle);
    assert_eq!(TaskBlocker::Selection.action(), TaskAction::Select);
    assert_eq!(status.discovery, Discovery::Off);
    assert!(status.verified.is_none() && status.traffic.is_none());
    assert_eq!(
        profile.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn managed_objects_and_list_updates_are_owned_and_shareable() {
    use ito_profile::{ListUpdate, ManagedProfile, PlaybackReader, ProfileClient, Subscription};
    fn owned<T: Send + Sync + 'static>() {}
    owned::<ManagedProfile>();
    owned::<ProfileClient>();
    owned::<PlaybackReader>();
    owned::<Subscription>();
    owned::<ListUpdate>();
    owned::<ito_profile::Torrent>();
    owned::<ito_profile::FileEntry>();
}

#[test]
fn adding_a_paused_torrent_owns_the_first_selection_in_one_visible_change() {
    use ito_profile::{
        AddOptions, Desired, FileChoice, Filter, HostTaskId, ListUpdate, ManagedProfile,
        PrincipalId, ProfileOptions, SelectionStatus, ShutdownState, Torrent,
        create_private_directory,
    };
    use std::time::Duration;
    let workspace = tempfile::tempdir().expect("private");
    let db = workspace.path().join("db");
    let root = workspace.path().join("downloads");
    create_private_directory(&db).expect("database directory");
    let options = ProfileOptions::new(db.join("tasks.db"), root.clone());
    let host = ManagedProfile::create(options).expect("host");
    let owner = PrincipalId::new(1).expect("first principal");
    let app = host.client(owner).expect("grant");
    let original = "12345678-9ABC-1234-5678-ABCDEF012345";
    let key: HostTaskId = original.parse().expect("host UUID");
    assert_eq!(key.to_string(), original.to_ascii_lowercase());
    assert_eq!(HostTaskId::from_bytes(key.to_bytes()), key);
    let torrent = Torrent::parse(
        b"d4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:01234567890123456789ee",
    )
    .expect("one file");
    let choice = AddOptions::default().paused();
    let accepted = app
        .add(key, &torrent, choice.clone())
        .expect("first acceptance");
    let before = app.task_view(accepted.task).expect("view");
    assert_eq!(before.record.desired, Desired::Paused);
    assert_eq!(before.record.control_version, ControlVersion::INITIAL);
    assert_eq!(before.record.revision.get(), 1);
    assert_eq!(before.record.sequence.get(), 1);
    assert!(matches!(
        before.record.selection,
        Some(SelectionStatus::Pending(_))
    ));
    assert!(root.join("x").is_file());
    assert_eq!(app.add(key, &torrent, choice.clone()), Ok(accepted));
    for other in [
        AddOptions::default(),
        AddOptions::new(FileChoice::Only(vec![torrent.files()[0].file_id])).paused(),
    ] {
        assert_eq!(
            app.add(key, &torrent, other),
            Err(ProfileError::Storage(StoreFailure::RequestConflict))
        );
    }
    let list = app.subscribe(Filter::All).expect("subscribe");
    assert_eq!(
        list.next(Duration::ZERO),
        Ok(Some(ListUpdate::Full(vec![before])))
    );
    let renewed = host.client(owner).expect("replace grant");
    assert_eq!(
        app.add(key, &torrent, choice.clone()),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(renewed.add(key, &torrent, choice.clone()), Ok(accepted));
    let second = host
        .client(PrincipalId::new(2).expect("second principal"))
        .expect("second grant");
    let other = second
        .add(key, &torrent, choice.clone())
        .expect("independent namespace");
    assert_ne!(accepted.task, other.task);
    assert!(root.join("x(1)").is_file());
    assert!(!root.join("x(2)").exists());
    assert_eq!(
        host.shutdown(Duration::from_secs(20)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(second.add(key, &torrent, choice), Err(ProfileError::Closed));
}

#[test]
fn explicit_providers_require_no_external_version_or_platform_access() {
    use ito_profile::{KeyVersion, ManagedProfile, ProfileOptions};
    let provider = std::sync::Arc::new(Unavailable);
    let options = ProfileOptions::new("unused", "unused")
        .keys(provider.clone())
        .resolver(provider);
    let _: fn(&ManagedProfile) -> Result<KeyVersion, ProfileError> = ManagedProfile::rotate_key;
    #[cfg(target_os = "macos")]
    let _: fn(ProfileOptions, ito_profile::Keychain) -> ProfileOptions =
        |options, chain| options.keys(std::sync::Arc::new(chain));
    drop(options);
}
