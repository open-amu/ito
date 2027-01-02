//! A host can implement its providers and use the managed API without
//! importing the driver, domain, storage or port crates.
#![cfg(feature = "native")]

use ito_profile::{
    Completion, ControlVersion, DomainError, History, KeySlot, KeyStore, MAX_DNS_ANSWERS,
    NetworkCapabilities, NetworkCapability, NetworkLimits, NetworkSettings, PlanError,
    ProfileError, ProfileId, Resolver, RestoreReview, SecretKey, ServiceError, SourceError,
    StoreEpoch, StoreFailure, TrackerError,
};
use std::net::Ipv4Addr;

#[test]
fn bootstrap_options_are_bounded_and_need_no_open_profile() {
    let base = ito_profile::ProfileOptions::new("tasks.db", "downloads");
    let contacts: Vec<_> = (0..17)
        .map(|i| format!("node{i}.example.org:6881"))
        .collect();
    let contacts: Vec<_> = contacts.iter().map(String::as_str).collect();
    assert!(base.clone().dht_bootstrap(&contacts[..16]).is_ok());
    assert!(matches!(
        base.clone().dht_bootstrap(&contacts),
        Err(SourceError::Limit)
    ));
    for invalid in [
        &[][..],
        &["10.0.0.1:6881"],
        &["a.example.org:6881", "A.example.org.:6881"],
    ] {
        assert!(matches!(
            base.clone().dht_bootstrap(invalid),
            Err(SourceError::Invalid)
        ));
    }
}

#[test]
fn build_information_matches_acceptance_of_every_network_capability() {
    use NetworkCapability::*;
    use ito_profile::{EngineInfo, ManagedProfile, ProfileOptions, ShutdownState, info};
    use std::time::Duration;

    let EngineInfo {
        engine_version,
        backends,
        network,
    } = info();
    assert_eq!(engine_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(backends, ["libtorrent"]);
    assert_eq!(
        network,
        [
            OutboundTcp,
            HttpTracker,
            HttpsTracker,
            UdpTracker,
            Dht,
            Pex,
            Listen,
            Utp,
            PortMapping,
            Ipv6
        ]
        .into()
    );
    assert_eq!(NetworkCapability::ALL.len(), 15);
    let temp = tempfile::tempdir().expect("temporary");
    let database = temp.path().join("db");
    ito_profile::create_private_directory(&database).expect("database");
    let host = ManagedProfile::create(ProfileOptions::new(
        database.join("tasks.db"),
        temp.path().join("files"),
    ))
    .expect("create");
    let mut saved = NetworkSettings::CLOSED;
    assert_eq!(
        host.network_policy()
            .map(|snapshot| snapshot.policy().settings()),
        Ok(saved)
    );
    let limits = NetworkLimits::new(Some(150), Some(65536), Some(32768)).expect("totals");
    for feature in NetworkCapability::ALL {
        let proposed =
            NetworkSettings::new([OutboundTcp, feature].into(), limits).expect("proposed");
        let confirm = || host.configure_network(proposed, Default::default());
        let first = confirm();
        assert_eq!(first, confirm(), "{feature:?}");
        if network.contains(feature) {
            saved = proposed;
            assert_eq!(first.expect("supported").policy().settings(), saved);
        } else {
            assert_eq!(
                first,
                Err(ProfileError::UnsupportedNetwork([feature].into()))
            );
        }
        assert_eq!(
            host.network_policy()
                .map(|snapshot| snapshot.policy().settings()),
            Ok(saved)
        );
    }
    let all = NetworkSettings::new(NetworkCapabilities::ALL, limits).expect("all");
    let absent = NetworkCapability::ALL
        .into_iter()
        .filter(|f| !network.contains(*f))
        .collect();
    assert_eq!(
        host.configure_network(all, Default::default()),
        Err(ProfileError::UnsupportedNetwork(absent))
    );
    assert_eq!(
        host.network_policy()
            .map(|snapshot| snapshot.policy().settings()),
        Ok(saved)
    );
    host.configure_network(NetworkSettings::CLOSED, Default::default())
        .expect("withdraw");
    assert_eq!(
        host.network_policy()
            .map(|snapshot| snapshot.policy().settings()),
        Ok(NetworkSettings::CLOSED)
    );
    assert_eq!(
        host.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(
        host.configure_network(all, Default::default()),
        Err(ProfileError::Closed)
    );
    assert_eq!(host.network_policy(), Err(ProfileError::Closed));
}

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

#[test]
fn the_host_can_name_provider_errors_without_a_restore_provider() {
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
}

#[test]
fn finite_limits_allow_skipping_malformed_tracker_lists_but_never_duplicate_keys() {
    let limits = NetworkLimits::new(Some(8), Some(65_536), Some(4_096)).expect("positive limits");
    let capabilities = NetworkCapabilities::from([
        NetworkCapability::OutboundTcp,
        NetworkCapability::HttpsTracker,
    ]);
    let settings = NetworkSettings::new(capabilities, limits).expect("requested network");
    assert_eq!(settings.limits(), Some(limits));
    let info = "4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:01234567890123456789ee";
    let skipped = format!("d13:announce-listi1e{info}");
    let torrent = ito_profile::Torrent::parse(skipped.as_bytes()).expect("skip malformed list");
    assert_eq!(torrent.title(), "x");
    assert_eq!(torrent.files().len(), 1);
    assert_eq!(torrent.files()[0].bytes, 1);

    let duplicate = format!("d13:announce-listi1e13:announce-listle{info}");
    assert_eq!(
        ito_profile::Torrent::parse(duplicate.as_bytes()).err(),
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
fn a_host_reviews_plain_data_and_cannot_substitute_a_different_history() {
    use ito_profile::{ManagedProfile, ProfileOptions, ShutdownState};
    use std::time::Duration;
    let temp = tempfile::tempdir().expect("temporary");
    let directory = temp.path().join("db");
    ito_profile::create_private_directory(&directory).expect("private");
    let options = ProfileOptions::new(directory.join("tasks.db"), temp.path().join("files"));
    let host = ManagedProfile::create(options).expect("create");
    assert_eq!(host.restore_review(), Ok(None));
    let history = History {
        profile: host.profile_id(),
        epoch: StoreEpoch::new(1).expect("original"),
    };
    let forged = RestoreReview {
        history,
        previous: history,
        watermark: 0,
        sessions: Vec::new(),
        tasks: Vec::new(),
        additional: Vec::new(),
        nonce: [0; 16],
    };
    assert_eq!(host.verify_restore(&forged), Ok(false));
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(host.verify_restore(&forged), Err(ProfileError::Closed));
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
    owned::<ito_profile::Export>();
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

#[test]
fn an_unknown_outcome_never_suggests_retrying_a_refused_call() {
    use ito_profile::ErrorAction;

    for error in [
        ProfileError::Storage(StoreFailure::OutcomeUnknown),
        ProfileError::Service(ServiceError::Storage(StoreFailure::OutcomeUnknown)),
        ProfileError::from(ServiceError::Storage(StoreFailure::OutcomeUnknown)),
    ] {
        assert_eq!(error.action(), ErrorAction::ResolveOutcome);
        assert_eq!(error.to_string(), "operation outcome needs verification");
    }
    assert_eq!(
        ProfileError::from(StoreFailure::Busy).action(),
        ErrorAction::RetryLater
    );
    let denied = [NetworkCapability::Dht, NetworkCapability::Pex].into();
    let error = ProfileError::UnsupportedNetwork(denied);
    assert_eq!(error.action(), ErrorAction::ConfigureNetwork);
    assert_eq!(error.to_string(), "unsupported network capabilities");
}

#[test]
fn call_errors_distinguish_cancellation_shutdown_and_the_scope_of_recovery() {
    use ito_profile::ErrorAction::*;
    let expected = ControlVersion::INITIAL;
    let actual = ControlVersion::new(2).expect("another intent");
    let changed = PlanError::Domain(DomainError::VersionConflict { expected, actual });
    for (error, next) in [
        (ProfileError::Cancelled, Stop),
        (ProfileError::ReaderClosed, ReopenHandle),
        (StoreFailure::Closed.into(), ReopenHandle),
        (ProfileError::Closed, ReopenProfile),
        (ProfileError::Thread, ReopenProfile),
        (ProfileError::Timeout, Refresh),
        (ProfileError::Missing, Refresh),
        (ProfileError::UnsupportedLayout, NewProfile),
        (ServiceError::Planning(changed).into(), Refresh),
        (StoreFailure::Unauthorized.into(), CheckAccess),
        (StoreFailure::WrongEpoch.into(), CheckHistory),
        (StoreFailure::RecoveryRequired.into(), VerifyRestore),
        (StoreFailure::QuotaExceeded.into(), FreeCapacity),
        (StoreFailure::RequestConflict.into(), CheckTaskId),
        (StoreFailure::Unavailable.into(), VerifyFiles),
        (StoreFailure::Full.into(), FreeSpace),
        (StoreFailure::OutputFull.into(), FreeSpaceAndRecheck),
        (StoreFailure::Corrupt.into(), Inspect),
        (SourceError::Invalid.into(), CorrectInput),
        (SourceError::Limit.into(), CheckLimits),
        (SourceError::KeyUnavailable.into(), UnlockKeys),
        (SourceError::ProtectionFailed.into(), Inspect),
    ] {
        assert_eq!(error.action(), next, "{error:?}");
    }
}
