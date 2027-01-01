//! Keep the connection request independent from local handle capacity.
//! Neither the historical limit nor the default is a physical grant.

use super::*;

fn requested(budget: NetworkLimits, count: u8) -> NetworkPolicy {
    let tcp = [NetworkCapability::OutboundTcp].into();
    let settings = NetworkSettings::new(tcp, budget).expect("outbound");
    NetworkPolicy::initial()
        .configure_shared(
            settings,
            NetworkConditions::default(),
            NonZeroU8::new(count).expect("members"),
        )
        .expect("configure")
        .expect("changed")
}

#[test]
fn task_defaults_and_explicit_ceilings_share_the_actual_total() {
    let total = NetworkLimits::default();
    assert_eq!(total.connections(), 500);
    assert_eq!(TaskLimits::DEFAULT_CONNECTIONS, 100);
    assert_eq!(NetworkLimits::MAX_SESSION_CONNECTIONS, 200);
    let explicit = TaskLimits::new(Some(200), None, None).expect("largest task");
    assert_eq!(TaskLimits::new(Some(201), None, None), None);
    assert_eq!(total.handle_limit(), None);
    for (count, inherited, maximum) in [(1, 100, 200), (3, 100, 166), (5, 100, 100), (8, 62, 62)] {
        let policy = requested(total, count);
        let eligible = policy.evaluate(context());
        for (cap, ceiling) in [(TaskLimits::default(), inherited), (explicit, maximum)] {
            let settings = eligible.limited_by(cap).settings();
            assert_eq!(
                settings.limits(),
                NetworkLimits::new(Some(ceiling), None, None)
            );
            assert!(ceiling * u32::from(count) <= total.connections());
        }
        let historical = policy.evaluate_historical(context()).settings();
        assert_eq!(
            historical.limits().expect("original limit").connections(),
            16
        );
    }
}

#[test]
fn the_effective_connection_budget_can_close_but_never_enlarge_the_request() {
    let total = NetworkLimits::new(None, Some(8), None).expect("default connections");
    for available in [0, 1, 60, 499, 500, u32::MAX] {
        let limits = total.with_handle_limit(available);
        let effective = available.min(500);
        assert_eq!(limits.connections(), effective);
        assert_eq!(limits.requested_connections(), 500);
        assert_eq!(
            limits.handle_limit(),
            (effective < 500).then_some(effective)
        );
        assert_eq!(limits.with_handle_limit(available), limits);
        let policy = requested(limits, 2);
        let grant = policy.evaluate(context()).limited_by(TaskLimits::default());
        if effective == 0 {
            assert_eq!(grant.settings(), NetworkSettings::CLOSED);
            assert_eq!(
                grant.denial(NetworkCapability::OutboundTcp),
                Some(NetworkDenial::Handles)
            );
        } else {
            let actual = grant.settings().limits().expect("physical");
            assert_eq!(actual.connections(), (effective / 2).clamp(1, 100));
            assert_eq!(actual.handle_limit(), None);
            assert_eq!(actual.download(), Some(4));
            assert_eq!(actual.upload(), None);
        }
    }
}
