//! A local port can remain open after a mapping fails. A stale
//! mapping observation cannot be reused for that fallback listener.

use super::*;
use crate::{Mapping, NetworkCapability::PortMapping, announce::AnnounceResult};

fn listening(mapping: Mapping) -> Listening {
    Listening::Active {
        port: 4101,
        utp: true,
        mapping,
    }
}

#[test]
fn a_mapping_report_must_agree_with_the_request_and_the_verified_route() {
    let (_, task, binding) = fixture::confirmed(1);
    let (_temp, app, _) = fixture::unscheduled();
    let shared = &app.shared;
    let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
    let plain = NetworkCapabilities::from([OutboundTcp, HttpTracker, Listen, Utp]);
    let mapped = NetworkCapabilities::from([OutboundTcp, HttpTracker, Listen, Utp, PortMapping]);
    let confirm = |caps| {
        let settings = NetworkSettings::new(
            caps,
            NetworkLimits::new(Some(16), Some(65_536), Some(8192)).expect("budget"),
        )
        .expect("settings");
        let next = network
            .configure_shared(
                &network.policy().expect("prior"),
                settings,
                Default::default(),
                crate::SESSIONS,
            )
            .expect("confirm");
        *shared.network.lock().expect("cache") = Some(next.clone());
        (next.policy().network_version(), task.control_version())
    };
    let mut context = NetworkContext {
        build: mapped,
        driver: mapped,
        probe: mapped,
        source: mapped,
        user: mapped,
        output_authorized: true,
        privacy: SourcePrivacy::Public,
    };
    let mut route = Route::default();
    let now = Instant::now();
    let mut sample = Observation::transferring(&task, binding, now);
    let mut recent = status::Recent::default();
    let mut view = TaskView::recorded(Projection::from_task(&task, NonZeroU64::MIN));
    let delivered = |mut view: TaskView| {
        status::current_network(shared, std::slice::from_mut(&mut view));
        assert_eq!(view.status.network, None);
        assert_eq!(view.status.discovery, Discovery::Off);
        view.status.listening
    };
    let version = confirm(mapped);
    for (mapping, actual, valid) in [
        (Mapping::Off, plain, false),
        (Mapping::Active, plain, false),
        (Mapping::Unavailable, mapped, false),
        (Mapping::Failed, mapped, false),
        (Mapping::Unavailable, plain, true),
        (Mapping::Failed, plain, true),
        (Mapping::Active, mapped, true),
    ] {
        context.driver = actual;
        route.listening = listening(mapping);
        route.review = Some((version, Review::Open, context));
        let expected = if valid {
            route.listening
        } else {
            Listening::Off
        };
        for _ in 0..2 {
            let fact = route.fact(shared, &task, &mut sample);
            assert_eq!(
                fact,
                RouteFact::Active(Some(AnnounceResult::Authenticating))
            );
            assert_eq!(sample.listening, expected);
            recent.publish(
                &task,
                Report::Live(Hold::default(), fact, sample.clone()),
                now,
            );
            view.status = recent.since(&mut 0)[0].at(now);
            assert_eq!(delivered(view.clone()), expected);
        }
    }
    let id = task.execution().task;
    let paused = task.pause(id, task.control_version()).expect("pause");
    let resumed = paused.resume(id, paused.control_version()).expect("resume");
    assert_eq!(
        route.fact(shared, &resumed, &mut sample),
        RouteFact::Pending
    );
    assert_eq!(sample.listening, Listening::Off);

    for denied in [
        NetworkContext {
            output_authorized: false,
            ..context
        },
        NetworkContext {
            user: NetworkCapabilities::NONE,
            ..context
        },
        NetworkContext {
            driver: [OutboundTcp, HttpTracker, Listen, PortMapping].into(),
            ..context
        },
    ] {
        route.review = Some((version, Review::Open, denied));
        route.fact(shared, &task, &mut sample);
        assert_eq!(sample.listening, Listening::Off);
    }
    route.review = Some((version, Review::Open, context));

    // Keep the listener, but retire the mapping. Both the queued
    // snapshot and the old readback must stop reporting the port.
    let next = confirm(plain);
    assert_ne!(next.0, version.0);
    assert_eq!(delivered(view.clone()), Listening::Off);
    assert_eq!(route.fact(shared, &task, &mut sample), RouteFact::Pending);
    assert_eq!(sample.listening, Listening::Off);
    context.driver = plain;
    route.review = Some((next, Review::Open, context));
    for stale in [Mapping::Active, Mapping::Failed, Mapping::Unavailable] {
        route.listening = listening(stale);
        route.fact(shared, &task, &mut sample);
        assert_eq!(sample.listening, Listening::Off);
    }
    route.listening = listening(Mapping::Off);
    route.fact(shared, &task, &mut sample);
    assert_eq!(sample.listening, listening(Mapping::Off));

    // Even an identical fresh authorization cannot revive an old grant.
    let renewed = confirm(mapped);
    assert_ne!(renewed.0, version.0);
    assert_eq!(delivered(view.clone()), Listening::Off);
    context.driver = mapped;
    route.review = Some((renewed, Review::Open, context));
    route.listening = listening(Mapping::Active);
    let fact = route.fact(shared, &task, &mut sample);
    recent.publish(
        &task,
        Report::Live(Hold::default(), fact, sample.clone()),
        now,
    );
    view.status = recent.since(&mut 0)[0].at(now);
    assert_eq!(delivered(view.clone()), listening(Mapping::Active));
    shared.stop();
    assert_eq!(delivered(view), Listening::Off);
    assert_eq!(route.fact(shared, &task, &mut sample), RouteFact::Pending);
    assert_eq!(sample.listening, Listening::Off);
    shared.announcers.join().expect("join");
}
