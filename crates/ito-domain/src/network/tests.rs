//! Recreate the profile and a single execution independently. A requested
//! feature must pass its own gates before the host may attempt to use it.

mod connections;
mod eligibility;
mod intersection;
mod origin;
mod profile;

use super::*;

fn settings(features: NetworkCapabilities) -> NetworkSettings {
    let limits = NetworkLimits::new(Some(8), Some(1000), Some(500)).expect("finite limits");
    NetworkSettings::new(features, limits).unwrap_or(NetworkSettings::CLOSED)
}

fn policy(features: NetworkCapabilities) -> NetworkPolicy {
    let initial = NetworkPolicy::initial();
    initial
        .configure(settings(features), NetworkConditions::default())
        .expect("first transition")
        .unwrap_or(initial)
}

fn context() -> NetworkContext {
    NetworkContext {
        build: NetworkCapabilities::ALL,
        driver: NetworkCapabilities::ALL,
        probe: NetworkCapabilities::ALL,
        source: NetworkCapabilities::ALL,
        user: NetworkCapabilities::ALL,
        privacy: SourcePrivacy::Public,
        output_authorized: true,
    }
}

#[test]
fn missing_rates_are_independent_and_task_ceilings_still_intersect() {
    let caps = [NetworkCapability::OutboundTcp].into();
    let open = |limits| NetworkSettings::new(caps, limits).expect("open");
    let both = NetworkLimits::default();
    assert_eq!(
        both,
        NetworkLimits::new(None, None, None).expect("defaults")
    );
    assert_eq!((both.download(), both.upload()), (None, None));
    assert!(both.connections() > 0);
    assert_eq!(
        open(both).intersect(NetworkSettings::CLOSED),
        NetworkSettings::CLOSED
    );
    let limits = |download, upload| NetworkLimits::new(Some(12), download, upload).expect("limits");
    let up = open(limits(None, Some(30)));
    let down = open(limits(Some(60), None));
    assert_eq!(up.intersect(down), open(limits(Some(60), Some(30))));
    assert_eq!(down.intersect(up), up.intersect(down));
    for settings in [up, down, open(both)] {
        let p = NetworkPolicy::initial()
            .configure_shared(
                settings,
                NetworkConditions::default(),
                NonZeroU8::new(3).expect("three"),
            )
            .expect("configure")
            .expect("changed");
        let allocation = p.evaluate(context());
        let actual = allocation.settings().limits().expect("eligible");
        assert_eq!(actual.download(), (settings == down).then_some(20));
        assert_eq!(actual.upload(), (settings == up).then_some(10));
        let highest = TaskLimits::new(None, Some(i32::MAX as u32), None).expect("high");
        let capped = allocation
            .limited_by(highest)
            .settings()
            .limits()
            .expect("eligible");
        assert_eq!(
            capped.download(),
            Some(actual.download().unwrap_or(NetworkLimits::MAX_SESSION_RATE))
        );
        let task = TaskLimits::new(None, Some(35), Some(9)).expect("task");
        let restricted = allocation
            .limited_by(task)
            .settings()
            .limits()
            .expect("eligible");
        assert_eq!(
            restricted.download(),
            Some(if settings == down { 20 } else { 35 })
        );
        assert_eq!(restricted.upload(), Some(9));
    }
}
