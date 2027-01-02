//! An incoming port and the authenticated sources can become available
//! independently. Close both views on a stale review or shutdown.

mod mapping;

use super::*;
use crate::{Discovery, NetworkLimits, Projection, TaskView, fixture, status};
use NetworkCapability::{HttpTracker, Listen, OutboundTcp, Utp};
use std::num::NonZeroU64;

#[test]
fn the_live_listener_can_narrow_discovery_to_ipv6_only() {
    use NetworkCapability::{Dht, Ipv6};
    use ito_libtorrent::ListenerConfig;
    let local = "2001:4860:1::1".parse().expect("global IPv6");
    let listener =
        ListenerConfig::new_ipv6(local, std::num::NonZeroU32::MIN, 4101).expect("listener");
    let route = Route {
        endpoint: Some(listener),
        ..Route::default()
    };
    assert_eq!(
        route.families([Listen, Ipv6, Dht].into()),
        PeerFamilies::Ipv6
    );
    assert_eq!(
        route.families([OutboundTcp, Ipv6, Dht].into()),
        PeerFamilies::Dual
    );
    assert_eq!(
        route.families([OutboundTcp, Dht].into()),
        PeerFamilies::Ipv4
    );
}

#[test]
fn a_confirmed_port_does_not_authenticate_a_tracker_or_survive_a_policy_change() {
    check_late_delivery(false);
}

#[test]
fn a_confirmed_port_is_withdrawn_at_shutdown_even_before_the_next_report() {
    check_late_delivery(true);
}

fn check_late_delivery(stopping: bool) {
    let (_, task, binding) = fixture::confirmed(1);
    let (_temp, app, _) = fixture::unscheduled();
    let shared = &app.shared;
    let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
    let confirm = |settings| {
        let next = network
            .configure_shared(
                &network.policy().expect("prior"),
                settings,
                Default::default(),
                crate::SESSIONS,
            )
            .expect("confirm");
        *shared.network.lock().expect("cache") = Some(next.clone());
        next.policy().network_version()
    };
    let requested = NetworkSettings::new(
        [OutboundTcp, HttpTracker, Listen, Utp].into(),
        NetworkLimits::new(Some(16), Some(65_536), Some(8192)).expect("budget"),
    )
    .expect("policy");
    let version = (confirm(requested), task.control_version());
    let all = NetworkCapabilities::ALL;
    let mut context = NetworkContext {
        build: all,
        driver: all,
        probe: all,
        source: all,
        user: all,
        output_authorized: true,
        privacy: SourcePrivacy::Public,
    };
    let active = Listening::Active {
        port: 4101,
        utp: true,
        mapping: crate::Mapping::Off,
    };
    let mut route = Route {
        limits: ito_domain::TaskLimits::new(Some(1), Some(1024), Some(512)).expect("caps"),
        ..Route::default()
    };
    let now = Instant::now();
    let mut sample = Observation::transferring(&task, binding, now);
    let mut recent = status::Recent::default();
    let delivered = |mut view: TaskView| {
        status::current_network(shared, std::slice::from_mut(&mut view));
        assert_eq!(view.status.network, None);
        assert_eq!(view.status.discovery, Discovery::Off);
        view.status.listening
    };
    let mut view = TaskView::recorded(Projection::from_task(&task, NonZeroU64::MIN));
    assert_eq!(view.status.listening, Listening::Off);
    for expected in [
        Listening::Unavailable,
        Listening::PortUnavailable,
        Listening::Pending,
        active,
    ] {
        route.listening = expected;
        context.driver = if expected == active {
            all
        } else {
            [OutboundTcp, HttpTracker].into()
        };
        route.review = Some((version, Review::Open, context));
        let fact = route.fact(shared, &task, &mut sample);
        assert_eq!(
            sample.network.expect("review").settings().limits(),
            NetworkLimits::new(Some(1), Some(1024), Some(512)),
        );
        let live = Report::Live(Hold::default(), fact, sample.clone());
        recent.publish(&task, live, now);
        view.status = recent.since(&mut 0)[0].at(now);
        assert_eq!(delivered(view.clone()), expected);
    }
    let id = task.execution().task;
    let paused = task.pause(id, task.control_version()).expect("pause");
    let resumed = paused.resume(id, paused.control_version()).expect("resume");
    assert_eq!(
        route.fact(shared, &resumed, &mut sample),
        RouteFact::Pending
    );
    assert_eq!(sample.listening, Listening::Off);
    if stopping {
        shared.stop();
    } else {
        assert_ne!(confirm(NetworkSettings::CLOSED), version.0);
    }
    assert_eq!(delivered(view), Listening::Off);
    route.fact(shared, &task, &mut sample);
    assert_eq!(sample.listening, Listening::Off);
    shared.stop();
    shared.announcers.join().expect("join");
}
