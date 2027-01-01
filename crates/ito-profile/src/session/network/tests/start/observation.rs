//! No coordinator can replace these reports between policy confirmation
//! and readback. An old report must fail closed even on the same revision.

use super::*;
use crate::{Filter, ListUpdate, NetworkCapability::*, NetworkLimits};
use ito_domain::{NetworkDenial, NetworkPolicy};

#[test]
fn closing_the_host_policy_forgets_a_refused_gateway_even_when_no_listener_is_selected() {
    use ito_libtorrent::ListenerConfig;
    use ito_ports::network::NetworkHold;
    use std::num::NonZeroU32;

    let _sessions = sessions();
    let (_temp, app, _) = unscheduled();
    let shared = &app.shared;
    let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
    let requested = NetworkSettings::new(
        [Listen, PortMapping].into(),
        NetworkLimits::new(Some(16), Some(65_536), Some(8192)).expect("budget"),
    )
    .expect("mapped listener");
    let publish = |settings, shares, switching| {
        let policy = network
            .configure_shared(
                &network.policy().expect("prior"),
                settings,
                crate::NetworkConditions {
                    switching,
                    ..Default::default()
                },
                shares,
            )
            .expect("confirm");
        *shared.network.lock().expect("policy") = Some(policy);
    };
    let task_id = add(&app, 2).task;
    writer(&app, task_id, |worker, binding| {
        select(worker, binding);
        let plain = ListenerConfig::new([10, 0, 0, 2].into(), NonZeroU32::MIN, 4101)
            .expect("local listener");
        let mapped = plain
            .clone()
            .with_mapping([10, 0, 0, 1].into())
            .expect("gateway");
        worker.network.endpoint = Some(mapped.clone());
        let refused =
            NetworkProgress::Deferred(NetworkHold::MappingUnavailable(Duration::from_secs(30)));
        assert!(
            worker
                .network
                .listener_review(refused, requested)
                .expect("withdraw")
        );
        worker.network.invalidate();
        worker.network.endpoint = Some(plain);

        // Keep the physical route closed throughout. A budget change
        // while switching networks does not request another gateway attempt.
        for shares in [crate::SESSIONS, std::num::NonZeroU8::MIN] {
            publish(requested, shares, true);
            restrict(&app, worker, binding);
            assert_eq!(worker.network.refused_mapping.as_ref(), Some(&mapped));
        }
        publish(NetworkSettings::CLOSED, std::num::NonZeroU8::MIN, false);
        restrict(&app, worker, binding);
        assert_eq!(worker.network.refused_mapping, None);
        publish(requested, std::num::NonZeroU8::MIN, true);
        restrict(&app, worker, binding);
        assert_eq!(worker.network.refused_mapping, None);
    });
    shared.stop();
    shared.announcers.join().expect("join");
}

#[test]
fn unverified_protocols_do_not_prove_missing_sources_or_active_discovery() {
    let _sessions = sessions();
    let (_temp, app, _) = unscheduled();
    let shared = &app.shared;
    let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
    let policy = network
        .configure_shared(
            &network.policy().expect("prior"),
            NetworkSettings::new(
                [OutboundTcp, HttpTracker].into(),
                NetworkLimits::new(Some(16), Some(65_536), Some(8_192)).expect("budget"),
            )
            .expect("transport"),
            Default::default(),
            crate::SESSIONS,
        )
        .expect("confirm");
    *shared.network.lock().expect("policy") = Some(policy.clone());
    let task_id = add(&app, 2).task;
    writer(&app, task_id, |worker, binding| {
        select(worker, binding);
        let task = app.task(task_id).expect("selected");
        let versions = (policy.policy().network_version(), task.control_version());
        let mut context = worker.route_context(true).expect("available");
        worker.network.review = Some((versions, Review::Open, context));
        shared.parking.set(&task, worker.report(&task, false));
        let pending = app.task_view(task_id).expect("pending").status;
        assert_eq!(pending.network, None);
        assert_eq!(pending.discovery, Discovery::Off);
        context.user = NetworkCapabilities::NONE;
        for output in [true, false] {
            context.output_authorized = output;
            worker.network.review = Some((versions, Review::Waiting, context));
            shared.parking.set(&task, worker.report(&task, false));
            let blocked = app.task_view(task_id).expect("blocked").status;
            let review = blocked.network.expect("denied");
            let cause = if output {
                NetworkDenial::User
            } else {
                NetworkDenial::Output
            };
            assert_eq!(review.denial(HttpTracker), Some(cause));
            assert_eq!(review.denial(OutboundTcp), Some(cause));
            assert_eq!(blocked.discovery, Discovery::Off);
        }
    });
    shared.stop();
    shared.announcers.join().expect("join");
}

#[test]
fn a_changed_policy_expires_an_old_network_observation_on_queries_and_both_list_paths() {
    let _sessions = sessions();
    let (_temp, app, _) = unscheduled();
    let shared = &app.shared;
    let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
    let settings = NetworkSettings::new(
        [OutboundTcp, HttpTracker].into(),
        NetworkLimits::new(Some(16), Some(65_536), Some(8_192)).expect("budget"),
    )
    .expect("transport");
    let publish = |switching| {
        let next = network
            .configure_shared(
                &network.policy().expect("prior"),
                settings,
                crate::NetworkConditions {
                    switching,
                    ..Default::default()
                },
                crate::SESSIONS,
            )
            .expect("confirm");
        *shared.network.lock().expect("policy") = Some(next.clone());
        next
    };
    let first = publish(false);
    let task_id = add(&app, 2).task;
    writer(&app, task_id, |worker, binding| {
        select(worker, binding);
        let task = app.task(task_id).expect("selected");
        let updates = app.subscribe(Filter::Task(task_id)).expect("updates");
        let Some(ListUpdate::Full(initial)) = updates.next(Duration::ZERO).expect("snapshot")
        else {
            panic!("full");
        };
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].record.task, task_id);
        assert_eq!(initial[0].status.network, None);
        let observe = |policy: &NetworkPolicy| {
            let mut sample = Observation::transferring(&task, binding, Instant::now());
            let context = worker.route_context(true).expect("available");
            sample.network = Some(policy.evaluate(context));
            shared.parking.set(
                &task,
                Report::Live(Hold::default(), RouteFact::Active(None), sample),
            );
        };
        observe(first.policy());
        let active = app.task_view(task_id).expect("first route");
        assert_eq!(active.status.discovery, Discovery::Active);
        let eligible = active.status.network.expect("confirmed");
        assert_eq!(eligible.network_version(), first.policy().network_version());
        assert_eq!(eligible.denial(HttpTracker), None);
        assert_eq!(eligible.denial(Dht), Some(NetworkDenial::NotRequested));
        let next = publish(true);
        assert_ne!(eligible.network_version(), next.policy().network_version());
        let after = app.task_view(task_id).expect("changed policy");
        assert_eq!(after.record, active.record);
        assert_eq!(after.status.network, None);
        assert_eq!(after.status.discovery, Discovery::Off);
        let Some(ListUpdate::Changed(changed)) = updates.next(Duration::ZERO).expect("update")
        else {
            panic!("changed");
        };
        let fresh = app.subscribe(Filter::Task(task_id)).expect("new");
        let Some(ListUpdate::Full(full)) = fresh.next(Duration::ZERO).expect("full") else {
            panic!("full");
        };
        for list in [changed, full] {
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].record, active.record);
            assert_eq!(list[0].status.network, None);
            assert_eq!(list[0].status.discovery, Discovery::Off);
        }
        observe(next.policy());
        let current = app.task_view(task_id).expect("current");
        let restricted = current.status.network.expect("new review");
        assert_eq!(
            restricted.denial(OutboundTcp),
            Some(NetworkDenial::Switching)
        );
        assert_eq!(
            restricted.denial(HttpTracker),
            Some(NetworkDenial::Switching)
        );
        assert_eq!(current.status.discovery, Discovery::Off);
    });
    shared.stop();
    shared.announcers.join().expect("join");
}
