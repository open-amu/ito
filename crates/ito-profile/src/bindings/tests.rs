//! Exercise the generated conversions with real host IDs, checked goals and
//! storage failures before the foreign bindings are generated.

use crate::{
    ControlVersion, ErrorAction, FileId, HostTaskId, NetworkCapabilities, OpenInputs, PrincipalId,
    ProfileError, ProfileId, ProfileOptions, SharingCondition, SharingGoal, SharingInputs,
    StoreFailure, TaskId, UniFfiTag,
};
use std::{num::NonZeroU64, path::PathBuf, time::Duration};
use uniffi::{FfiConverter, Lift, Lower};

fn convert<T: FfiConverter<UniFfiTag>>(value: T) -> T {
    T::try_lift(T::lower(value)).expect("round trip")
}

#[test]
fn invalid_foreign_values_never_construct_a_grant_or_zero_key() {
    macro_rules! check {
        ($kind:ident) => {{
            let error = <$kind as Lift<UniFfiTag>>::try_lift(0).expect_err("zero");
            assert_eq!(
                error.downcast_ref::<ProfileError>(),
                Some(&ProfileError::Storage(StoreFailure::OutOfRange))
            );
            let last = $kind::new(u64::MAX).expect("largest value");
            assert_eq!(convert(last), last);
        }};
    }
    check!(PrincipalId);
    check!(ProfileId);
    check!(TaskId);
    check!(FileId);
    check!(ControlVersion);
    check!(NonZeroU64);
    assert!(<NetworkCapabilities as Lift<UniFfiTag>>::try_lift(u32::MAX).is_err());
    assert_eq!(convert(NetworkCapabilities::ALL), NetworkCapabilities::ALL);
    let bad = <String as Lower<UniFfiTag>>::lower("short".into());
    assert!(<HostTaskId as Lift<UniFfiTag>>::try_lift(bad).is_err());
    let key = HostTaskId::from_bytes([0xff; 16]);
    assert_eq!(convert(key), key);
}

#[test]
fn only_plain_open_inputs_are_rebuilt_with_the_default_providers() {
    let data = OpenInputs {
        database: PathBuf::from("profile.db"),
        root: PathBuf::from("data"),
        additional: vec![],
        expected: ProfileId::new(5),
        wait_budget: Some(Duration::ZERO),
    };
    let encoded = <OpenInputs as Lower<UniFfiTag>>::lower(data);
    let options = <ProfileOptions as Lift<UniFfiTag>>::try_lift(encoded).expect("options");
    assert_eq!(options.database, PathBuf::from("profile.db"));
    assert_eq!(options.root, PathBuf::from("data"));
    assert_eq!(options.expected, ProfileId::new(5));
    assert_eq!(options.wait_budget, Duration::ZERO);
    assert!(options.resolver.is_none());
    assert!(options.keys.is_none());
}

#[test]
fn never_substitute_a_foreign_path_with_a_different_spelling() {
    for value in [None, Some(String::new()), Some(String::from("a\0b"))] {
        let buffer = <Option<String> as Lower<UniFfiTag>>::lower(value);
        assert!(<PathBuf as Lift<UniFfiTag>>::try_lift(buffer).is_err());
    }
    let path = PathBuf::from("月\u{fffd}");
    assert_eq!(convert(path.clone()), path);
    #[cfg(unix)]
    let invalid = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![0xff])
    };
    #[cfg(windows)]
    let invalid = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0xd800])
    };
    #[cfg(any(unix, windows))]
    {
        let buffer = <PathBuf as Lower<UniFfiTag>>::lower(invalid.into());
        let path = <Option<String> as Lift<UniFfiTag>>::try_lift(buffer).expect("output");
        assert_eq!(path, None);
    }
}

#[test]
fn malformed_goals_do_not_bypass_the_original_domain_validation() {
    let invalid = SharingInputs::Any(vec![SharingCondition::UploadedBytes(0)]);
    let bytes = <SharingInputs as Lower<UniFfiTag>>::lower(invalid);
    assert!(<SharingGoal as Lift<UniFfiTag>>::try_lift(bytes).is_err());
    let goal = SharingGoal::all(&[SharingCondition::UploadedBytes(2)]).expect("one condition");
    for valid in [goal, SharingGoal::CONTINUOUS, SharingGoal::MANUAL_STOP] {
        assert_eq!(convert(valid.clone()), valid);
    }
}

#[test]
fn uncertain_storage_is_never_a_short_refusal_in_a_foreign_exception() {
    for (error, action) in [
        (StoreFailure::Busy, ErrorAction::RetryLater),
        (StoreFailure::OutcomeUnknown, ErrorAction::ResolveOutcome),
    ] {
        let value = <StoreFailure as Lower<UniFfiTag>>::lower(error);
        assert_eq!(
            <ErrorAction as Lift<UniFfiTag>>::try_lift(value).expect("action"),
            action
        );
    }
}

#[test]
fn network_inputs_never_turn_zero_or_unknown_budgets_into_active_grants() {
    use crate::{NetworkInputs, NetworkLimits, NetworkSettings, NetworkVersion};
    assert_eq!(convert(NetworkSettings::CLOSED), NetworkSettings::CLOSED);
    let limits = NetworkLimits::new(Some(1), Some(2), Some(3)).expect("limits");
    let settings = NetworkSettings::new(NetworkCapabilities::ALL, limits).expect("settings");
    assert_eq!(convert(settings), settings);
    let reduced = NetworkSettings::new(NetworkCapabilities::ALL, limits.with_handle_limit(0))
        .expect("blocked");
    assert_eq!(convert(reduced), settings);
    for (capabilities, connections, download, upload) in [
        (NetworkCapabilities::NONE, 1, 1, 1),
        (NetworkCapabilities::ALL, 0, 1, 1),
        (NetworkCapabilities::ALL, 1, 0, 1),
        (NetworkCapabilities::ALL, 1, 1, 0),
        (NetworkCapabilities::ALL, 1, u32::MAX, 1),
    ] {
        let bad = NetworkInputs::Open {
            capabilities,
            connections: Some(connections),
            download: Some(download),
            upload: Some(upload),
        };
        let bytes = <NetworkInputs as Lower<UniFfiTag>>::lower(bad);
        assert!(<NetworkSettings as Lift<UniFfiTag>>::try_lift(bytes).is_err());
    }
    for (download, upload) in [(None, None), (None, Some(1)), (Some(2), None)] {
        let input = NetworkInputs::Open {
            capabilities: NetworkCapabilities::ALL,
            connections: None,
            download,
            upload,
        };
        let bytes = <NetworkInputs as Lower<UniFfiTag>>::lower(input);
        let value = <NetworkSettings as Lift<UniFfiTag>>::try_lift(bytes).expect("settings");
        assert_eq!(value.limits(), NetworkLimits::new(None, download, upload));
        assert_eq!(convert(value), value);
    }
    assert!(<NetworkVersion as Lift<UniFfiTag>>::try_lift(u64::MAX).is_err());
}

#[test]
fn a_foreign_policy_receipt_never_becomes_a_trusted_snapshot() {
    use crate::{
        NetworkConditions, NetworkReceipt, NetworkSettings, NetworkSnapshot, NetworkVersion,
        StoreEpoch,
    };
    let receipt = NetworkReceipt {
        profile: ProfileId::new(1).expect("profile"),
        store_epoch: StoreEpoch::new(1).expect("epoch"),
        network_version: NetworkVersion::new(1).expect("version"),
        settings: NetworkSettings::CLOSED,
        handle_limit: None,
        conditions: NetworkConditions::default(),
        budget_shares: 1,
    };
    let value = <NetworkReceipt as Lower<UniFfiTag>>::lower(receipt);
    assert!(<NetworkSnapshot as Lift<UniFfiTag>>::try_lift(value).is_err());
}

#[test]
fn a_foreign_edit_still_checks_each_ceiling_and_nonzero_slot() {
    use crate::{LimitInputs, QueueMove, TaskEdit, TaskLimits, TrackerSlot};
    use std::num::NonZeroU16;
    for values in [
        LimitInputs {
            connections: Some(201),
            download: None,
            upload: None,
        },
        LimitInputs {
            connections: Some(0),
            download: None,
            upload: None,
        },
        LimitInputs {
            connections: Some(1),
            download: Some(u32::MAX),
            upload: None,
        },
        LimitInputs {
            connections: None,
            download: None,
            upload: Some(0),
        },
    ] {
        let bytes = <LimitInputs as Lower<UniFfiTag>>::lower(values);
        assert!(<TaskLimits as Lift<UniFfiTag>>::try_lift(bytes).is_err());
    }
    assert!(<NonZeroU16 as Lift<UniFfiTag>>::try_lift(0).is_err());
    for edit in [
        TaskEdit::Queue(QueueMove::Before(TaskId::new(2).expect("anchor"))),
        TaskEdit::Limits(TaskLimits::new(Some(8), None, Some(10)).expect("limits")),
        TaskEdit::Prefer(vec![FileId::new(1).expect("member")]),
        TaskEdit::Sharing(crate::SharingPolicy::Disabled),
        TaskEdit::RemoveTracker {
            slot: TrackerSlot::Initial(NonZeroU16::MAX),
        },
    ] {
        assert_eq!(convert(edit.clone()), edit);
    }
}

#[test]
fn a_foreign_root_list_cannot_redirect_a_task_through_an_empty_path() {
    use crate::AddOptions;
    let dir = std::env::temp_dir();
    let second = dir.join("second");
    let options = ProfileOptions::new(dir.join("profile.db"), dir.join("downloads"))
        .additional_roots(std::slice::from_ref(&second))
        .expect("roots");
    let lowered = <ProfileOptions as Lower<UniFfiTag>>::lower(options);
    let mut inputs = <OpenInputs as Lift<UniFfiTag>>::try_lift(lowered).expect("input");
    assert_eq!(inputs.additional.as_slice(), std::slice::from_ref(&second));
    let add = AddOptions::default().output(second.clone());
    assert_eq!(convert(add.clone()), add);
    inputs.additional.push(second);
    let bytes = <OpenInputs as Lower<UniFfiTag>>::lower(inputs);
    assert!(<ProfileOptions as Lift<UniFfiTag>>::try_lift(bytes).is_err());
    let invalid = AddOptions::default().output(PathBuf::new());
    let bytes = <AddOptions as Lower<UniFfiTag>>::lower(invalid);
    assert!(<AddOptions as Lift<UniFfiTag>>::try_lift(bytes).is_err());
}

#[test]
fn policy_queries_and_confirmation_report_the_same_request_and_handle_reduction() {
    use crate::{
        NetworkCapability, NetworkLimits, NetworkReceipt, NetworkSettings, NetworkSnapshot,
    };
    let (_sessions, _temp, host, _app) = crate::fixture::profile();
    let request = NetworkSettings::new(
        [NetworkCapability::OutboundTcp].into(),
        NetworkLimits::new(Some(i32::MAX as u32), None, None).expect("large request"),
    )
    .expect("outbound");
    let confirmed = host
        .configure_network(request, Default::default())
        .expect("confirm");
    let read = host
        .network_policy()
        .expect("read the stored policy without reconfirming");
    assert_eq!(read, confirmed);
    let limits = read.policy().settings().limits().expect("requested");
    let bytes = <NetworkSnapshot as Lower<UniFfiTag>>::lower(read);
    let receipt = <NetworkReceipt as Lift<UniFfiTag>>::try_lift(bytes).expect("report");
    assert_eq!(receipt.settings, request);
    assert_eq!(receipt.handle_limit, limits.handle_limit());
    assert_eq!(
        receipt.handle_limit.unwrap_or(i32::MAX as u32),
        limits.connections()
    );
    #[cfg(unix)]
    assert!(receipt.handle_limit.is_some());
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(crate::ShutdownState::Clean)
    );
}
