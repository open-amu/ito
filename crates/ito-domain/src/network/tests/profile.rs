//! The counter protects the whole profile, even if only conditions change.
//! Decode and replay cannot create a transition that configure would reject.

use super::*;

#[test]
fn each_share_is_positive_rounded_down_and_bound_by_the_native_session_ceiling() {
    let initial = NetworkPolicy::initial();
    let maximum = i32::MAX as u32;
    let full = NetworkSettings::new(
        [NetworkCapability::OutboundTcp].into(),
        NetworkLimits::new(
            Some(2 * NetworkLimits::MAX_SESSION_CONNECTIONS + 1),
            Some(maximum),
            Some(7),
        )
        .expect("full budget"),
    )
    .expect("request");
    let shares = NonZeroU8::new(2).expect("two shares");
    let split = initial
        .configure_shared(full, initial.conditions(), shares)
        .expect("advance")
        .expect("changed");
    assert_eq!(split.settings(), full);
    assert_eq!(
        split.evaluate(context()).settings().limits(),
        NetworkLimits::new(
            Some(NetworkLimits::MAX_SESSION_CONNECTIONS),
            Some(maximum / 2),
            Some(3)
        )
    );
    assert_eq!(
        split.configure_shared(full, split.conditions(), shares),
        Ok(None)
    );
    let tiny = split
        .configure_shared(full, initial.conditions(), NonZeroU8::MAX)
        .expect("advance")
        .expect("different shares");
    assert_eq!(tiny.network_version().get(), 3);
    assert_eq!(
        tiny.evaluate(context()).settings().limits(),
        NetworkLimits::new(Some(1), Some(maximum / 255), Some(1))
    );
    let closed = tiny
        .configure_shared(initial.settings(), initial.conditions(), shares)
        .expect("close")
        .expect("withdrawn");
    assert_eq!(closed.budget_shares(), NonZeroU8::MIN);
    assert_eq!(
        NetworkPolicy::rebuild_shared(
            closed.network_version(),
            initial.settings(),
            initial.conditions(),
            shares
        ),
        None
    );
    assert_eq!(
        initial.configure_shared(initial.settings(), initial.conditions(), shares),
        Ok(None)
    );
}

#[test]
fn a_new_history_can_only_start_closed_and_its_first_change_cannot_be_a_replay() {
    let first = NetworkPolicy::initial();
    assert_eq!(first.network_version(), NetworkVersion::INITIAL);
    assert_eq!(first.settings(), NetworkSettings::CLOSED);
    assert_eq!(first.conditions(), NetworkConditions::default());
    assert_eq!(
        first.configure(first.settings(), first.conditions()),
        Ok(None)
    );
    let switching = NetworkConditions {
        switching: true,
        ..first.conditions()
    };
    let changed = settings([NetworkCapability::HttpTracker].into());
    let rebuild = |number, requested, conditions| {
        NetworkPolicy::rebuild(
            NetworkVersion::new(number).expect("number"),
            requested,
            conditions,
        )
    };

    assert_eq!(rebuild(1, changed, switching), None);
    assert_eq!(rebuild(1, changed, first.conditions()), None);
    assert_eq!(rebuild(1, first.settings(), switching), None);
    assert_eq!(
        rebuild(1, first.settings(), first.conditions()),
        Some(first.clone())
    );
    assert_eq!(rebuild(2, first.settings(), first.conditions()), None);

    for (requested, conditions) in [
        (changed, switching),
        (changed, first.conditions()),
        (first.settings(), switching),
    ] {
        let second = first
            .configure(requested, conditions)
            .expect("transition")
            .expect("change");
        assert_eq!(second.network_version().get(), 2);
        assert_eq!(
            (second.settings(), second.conditions()),
            (requested, conditions)
        );
        assert_eq!(rebuild(2, requested, conditions), Some(second.clone()));
        assert_eq!(second.configure(requested, conditions), Ok(None));
        let third = second
            .configure(first.settings(), first.conditions())
            .expect("reset");
        assert_eq!(third, rebuild(3, first.settings(), first.conditions()));
        assert_eq!(third.expect("reset").network_version().get(), 3);
    }
    assert_eq!(first, NetworkPolicy::initial());
}

#[test]
fn the_last_representable_transition_allows_only_an_exact_replay() {
    let maximum = i64::MAX as u64;
    for bad in [0, maximum + 1, u64::MAX] {
        assert_eq!(NetworkVersion::new(bad), None);
    }
    let previous = NetworkPolicy::rebuild(
        NetworkVersion::new(maximum - 1).expect("penultimate counter"),
        NetworkSettings::CLOSED,
        NetworkConditions::default(),
    )
    .expect("closed");
    let last = previous
        .configure(
            settings([NetworkCapability::OutboundTcp].into()),
            previous.conditions(),
        )
        .expect("advance")
        .expect("change");
    assert_eq!(last.network_version().get(), maximum);
    assert_eq!(last.configure(last.settings(), last.conditions()), Ok(None));
    assert_eq!(
        last.configure(previous.settings(), last.conditions()),
        Err(DomainError::VersionExhausted)
    );
    assert_eq!(
        last.configure(
            last.settings(),
            NetworkConditions {
                paused: true,
                ..last.conditions()
            }
        ),
        Err(DomainError::VersionExhausted),
    );
    assert_eq!(last.network_version().get(), maximum);
}

#[test]
fn every_finite_limit_accepts_the_signed_maximum_and_rejects_zero_or_larger_values() {
    let upper = i32::MAX as u32;
    for bad in [0, upper + 1, u32::MAX] {
        assert_eq!(NetworkLimits::new(Some(bad), Some(1), Some(1)), None);
        assert_eq!(NetworkLimits::new(Some(1), Some(bad), Some(1)), None);
        assert_eq!(NetworkLimits::new(Some(1), Some(1), Some(bad)), None);
    }
    for value in [1, upper] {
        let limits =
            NetworkLimits::new(Some(value), Some(value), Some(value)).expect("within range");
        assert_eq!(
            (limits.connections(), limits.download(), limits.upload()),
            (value, Some(value), Some(value))
        );
        assert_eq!(
            NetworkSettings::new(NetworkCapabilities::NONE, limits),
            None
        );
        assert_eq!(NetworkSettings::CLOSED.limits(), None);
        assert_eq!(
            NetworkSettings::CLOSED.capabilities(),
            NetworkCapabilities::NONE
        );
    }
}

#[test]
fn the_persistent_encoding_is_independent_of_insertion_order_and_rejects_future_bits() {
    use NetworkCapability::*;
    let encoding = [
        OutboundTcp,
        Utp,
        Listen,
        PortMapping,
        HttpTracker,
        UdpTracker,
        HttpsTracker,
        Dht,
        Pex,
        LocalDiscovery,
        LocalNetwork,
        WebSeed,
        Proxy,
        Ipv6,
        PeerEncryption,
    ];
    assert_eq!(NetworkCapability::ALL, encoding);
    assert_eq!(NetworkCapabilities::ALL.bits(), 32767);
    for (offset, feature) in encoding.into_iter().enumerate() {
        let singleton = NetworkCapabilities::from([feature, feature]);
        assert_eq!(singleton.bits(), 1 << offset);
        assert_eq!(NetworkCapabilities::from_bits(1 << offset), Some(singleton));
        assert!(singleton.contains(feature));
    }
    assert_eq!(
        encoding.into_iter().rev().collect::<NetworkCapabilities>(),
        NetworkCapabilities::ALL
    );
    assert_eq!(
        NetworkCapabilities::from_bits(0),
        Some(NetworkCapabilities::NONE)
    );
    for bits in [32768, 32769, 1 << 31, u32::MAX] {
        assert_eq!(NetworkCapabilities::from_bits(bits), None);
    }
}

#[test]
fn a_profile_can_budget_many_sessions_but_each_execution_fits_its_receive_window() {
    for (requested, expected) in [
        (1, 1),
        (16, 16),
        (17, 17),
        (200, 200),
        (201, 200),
        (i32::MAX as u32, 200),
    ] {
        let limits =
            NetworkLimits::new(Some(requested), Some(65536), Some(2048)).expect("profile budget");
        let settings = NetworkSettings::new([NetworkCapability::OutboundTcp].into(), limits)
            .expect("TCP request");
        let policy = NetworkPolicy::initial()
            .configure(settings, NetworkConditions::default())
            .expect("version")
            .expect("changed");
        assert_eq!(policy.settings().limits(), Some(limits));
        let effective = policy.evaluate(context());
        assert_eq!(
            effective.settings().limits(),
            NetworkLimits::new(Some(expected), Some(65536), Some(2048))
        );
    }
}

#[test]
fn session_rates_match_the_native_bandwidth_classes_in_each_direction() {
    let maximum = i32::MAX as u32 / 3 * 2;
    assert_eq!(NetworkLimits::MAX_SESSION_RATE, maximum);
    for download in [1, maximum, maximum + 1, i32::MAX as u32] {
        for upload in [1, maximum, maximum + 1, i32::MAX as u32] {
            let requested =
                NetworkLimits::new(Some(1), Some(download), Some(upload)).expect("profile bounds");
            let settings = NetworkSettings::new([NetworkCapability::OutboundTcp].into(), requested)
                .expect("TCP");
            let policy = NetworkPolicy::initial()
                .configure(settings, NetworkConditions::default())
                .expect("version")
                .expect("changed");
            assert_eq!(policy.settings().limits(), Some(requested));
            assert_eq!(
                policy.evaluate(context()).settings().limits(),
                NetworkLimits::new(
                    Some(1),
                    Some(download.min(maximum)),
                    Some(upload.min(maximum))
                )
            );
        }
    }
}

#[test]
fn task_caps_only_narrow_the_share_and_cannot_open_a_denied_route() {
    let settings = settings([NetworkCapability::OutboundTcp].into());
    let split = NetworkPolicy::initial()
        .configure_shared(
            settings,
            NetworkConditions::default(),
            NonZeroU8::new(2).expect("two"),
        )
        .expect("advance")
        .expect("changed");
    let share = split.evaluate(context());
    let caps = TaskLimits::new(Some(2), Some(125), Some(300)).expect("finite");
    assert_eq!(
        share.limited_by(caps).settings().limits(),
        NetworkLimits::new(Some(2), Some(125), Some(250))
    );
    let upload = TaskLimits::new(None, None, Some(10)).expect("only upload");
    assert_eq!(
        share.limited_by(upload).settings().limits(),
        NetworkLimits::new(Some(4), Some(500), Some(10))
    );
    assert_eq!(share.limited_by(TaskLimits::default()), share);
    let mut denied = context();
    denied.output_authorized = false;
    let closed = split.evaluate(denied).limited_by(caps);
    assert_eq!(closed.settings(), NetworkSettings::CLOSED);
    assert_eq!(
        closed.denial(NetworkCapability::OutboundTcp),
        Some(NetworkDenial::Output)
    );
    for value in [0, (i32::MAX as u32) + 1, u32::MAX] {
        assert_eq!(TaskLimits::new(Some(value), None, None), None);
        assert_eq!(TaskLimits::new(None, Some(value), None), None);
        assert_eq!(TaskLimits::new(None, None, Some(value)), None);
    }
}
