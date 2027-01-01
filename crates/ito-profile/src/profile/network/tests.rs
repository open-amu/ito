//! A second confirmation must observe the first commit and cannot publish
//! its policy ahead of the previous caller.

use super::*;
use crate::{
    NetworkCapability, NetworkLimits, ShutdownState,
    fixture::{eventually, profile},
};
use std::{
    sync::{Barrier, TryLockError},
    thread,
    time::Duration,
};

mod dht;

#[test]
fn a_managed_listener_requires_an_explicit_switch_and_enables_only_its_own_transports() {
    use NetworkCapability::*;
    let (_sessions, _temp, host, _) = profile();
    let policy = NetworkSettings::new(
        [Listen, Utp, OutboundTcp, PortMapping].into(),
        NetworkLimits::new(Some(16), Some(65_536), Some(8_192)).expect("limits"),
    )
    .expect("direct listener");
    assert_eq!(
        host.network_policy()
            .map(|snapshot| snapshot.policy().settings()),
        Ok(NetworkSettings::CLOSED)
    );
    assert_eq!(
        host.configure_network(policy, Default::default())
            .expect("managed listening")
            .policy()
            .settings(),
        policy
    );
    let info = crate::info();
    for capability in [Listen, Utp, PortMapping] {
        assert!(info.network.contains(capability));
    }
    for capability in [LocalNetwork, LocalDiscovery, Proxy] {
        assert!(!info.network.contains(capability));
    }
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn concurrent_confirmations_keep_the_profile_open_and_publish_the_last_policy() {
    let (_sessions, _temp, host, _app) = profile();
    let shared = &host.shared;
    let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
    let settings = NetworkSettings::new(
        [NetworkCapability::OutboundTcp].into(),
        NetworkLimits::new(Some(16), Some(65_536), Some(8_192)).expect("budget"),
    )
    .expect("transport");
    let start = Barrier::new(2);
    let confirm = |paused| {
        start.wait();
        let conditions = NetworkConditions {
            paused,
            ..Default::default()
        };
        let snapshot = host
            .configure_network(settings, conditions)
            .expect("confirm");
        assert_eq!(snapshot.policy().settings(), settings);
        assert_eq!(snapshot.policy().conditions(), conditions);
        snapshot
    };
    let mut results = thread::scope(|scope| {
        // Pause publication. An independent reader can see the new policy
        // while the first caller still has to exclude the next confirmation.
        let cache = shared.network.lock().expect("hold publication");
        let open = scope.spawn(|| confirm(false));
        let paused = scope.spawn(|| confirm(true));
        let observed = scope
            .spawn(|| {
                eventually(|| network.policy().expect("durable").policy().settings() == settings)
            })
            .join();
        // A query must return the durable totals even before the caller can
        // publish them. Do not wait for the publication lock in the query.
        let (report, readback) = std::sync::mpsc::channel();
        let read = &host;
        scope.spawn(move || {
            report
                .send(
                    read.network_policy()
                        .map(|snapshot| snapshot.policy().settings()),
                )
                .expect("reader")
        });
        let totals = readback.recv_timeout(Duration::from_secs(10));
        let serialized = matches!(
            shared.configuration.try_lock(),
            Err(TryLockError::WouldBlock)
        );
        drop(cache);
        observed.expect("committed before publication");
        assert_eq!(totals.expect("independent reader"), Ok(settings));
        assert!(
            serialized,
            "configuration must exclude a second writer until publication"
        );
        [open.join().expect("open"), paused.join().expect("pause")]
    });
    results.sort_by_key(|snapshot| snapshot.policy().network_version());
    assert_eq!(results[0].policy().network_version().get(), 2);
    assert_eq!(results[1].policy().network_version().get(), 3);
    assert_eq!(network.policy().expect("latest"), results[1]);
    assert_eq!(
        shared.network.lock().expect("published").as_ref(),
        Some(&results[1])
    );
    shared.ensure_open().expect("still running");
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn one_running_writer_gets_the_whole_profile_budget_up_to_its_native_ceiling() {
    use crate::fixture::add;
    use ito_ports::network::NetworkSessionStore;
    let (_sessions, _temp, host, app) = profile();
    let task = add(&app, 2).task;
    eventually(|| app.task(task).expect("bound").checkpoint_serial().is_some());
    let binding = app
        .task(task)
        .expect("live")
        .writers()
        .bindings()
        .next()
        .expect("writer");
    let store = &*app.shared.store;
    let mut actual = Vec::new();
    let above = NetworkLimits::MAX_SESSION_CONNECTIONS + 1;
    for (connections, rate) in [(8, 65536), (above, i32::MAX as u32)] {
        let requested = NetworkSettings::new(
            [
                NetworkCapability::OutboundTcp,
                NetworkCapability::HttpTracker,
            ]
            .into(),
            NetworkLimits::new(Some(connections), Some(rate), Some(8192)).expect("limits"),
        )
        .expect("transport");
        let confirmation = host
            .configure_network(requested, Default::default())
            .expect("configure");
        eventually(|| {
            let status = store
                .network_status(store.history(), binding)
                .expect("observed");
            let Some(record) = status.latest.as_ref() else {
                return false;
            };
            if &record.action.policy == confirmation.policy()
                && status.covers(&record.action)
                && !record.action.needs_activation()
            {
                actual.push(record.action.settings().limits().expect("open"));
                true
            } else {
                false
            }
        });
    }
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(
        actual,
        [
            NetworkLimits::new(Some(8), Some(65536), Some(8192)).expect("one share"),
            NetworkLimits::new(
                Some(crate::TaskLimits::DEFAULT_CONNECTIONS),
                Some(NetworkLimits::MAX_SESSION_RATE),
                Some(8192)
            )
            .expect("clamped"),
        ]
    );
}

fn members() -> [crate::Binding; 9] {
    let (_, _, base) = crate::fixture::confirmed(1);
    std::array::from_fn(|i| {
        let mut member = base;
        let key = u64::try_from(i + 1).expect("key");
        member.attempt.execution.task = crate::TaskId::new(key).expect("task");
        member.attempt.execution.session.epoch =
            ito_domain::InstanceEpoch::new(key).expect("epoch");
        member.id = crate::BindingId::new(key).expect("binding");
        member
    })
}

#[test]
fn one_batch_has_a_fixed_deadline_and_only_returned_bindings_leave_it() {
    use crate::shared::NetworkShares;
    let now = std::time::Instant::now();
    let late = now + Duration::from_millis(950);
    let settings = tracked();
    let caps = settings.capabilities();
    let all = members();
    let mut group = NetworkShares::default();
    group.enter(all[0], caps, now).expect("first");
    for binding in &all[1..8] {
        group
            .enter(*binding, caps, late)
            .expect("another registration");
    }
    let single = ito_domain::NetworkPolicy::initial()
        .configure(settings, Default::default())
        .expect("valid")
        .expect("change");
    assert!(group.admitted(all[0], &single));
    assert!(!group.admitted(all[1], &single));
    assert_eq!(group.divisor(settings).get(), 8);
    assert_eq!(
        group.enter(all[8], caps, late),
        Err(ProfileError::Storage(StoreFailure::Busy))
    );
    assert_eq!(group.wait(late), Some(Duration::from_millis(50)));
    assert_eq!(
        group.wait(now + Duration::from_secs(1)),
        Some(Duration::ZERO)
    );
    group.published();
    group.enter(all[1], caps, late).expect("duplicate");
    assert_eq!(group.wait(late), None);
    group.leave(all[0], late);
    group.enter(all[8], caps, late).expect("replacement");
    group.leave(all[0], late);
    assert_eq!(group.divisor(settings).get(), 8);
    assert!(!group.admitted(all[0], &single));
    assert!(group.admitted(all[1], &single));
    let mut replacement = all[1];
    replacement.attempt.execution.session.epoch =
        ito_domain::InstanceEpoch::new(10).expect("new epoch");
    assert_eq!(
        group.enter(replacement, caps, late),
        Err(StoreFailure::Busy.into())
    );
    group.joined(all[1].attempt.execution.session);
    group.enter(replacement, caps, late).expect("new lifetime");
    group.joined(all[1].attempt.execution.session);
    assert_eq!(group.divisor(settings).get(), 8);
    assert!(!group.admitted(all[1], &single));
    assert_eq!(
        group.enter(all[1], caps, late),
        Err(StoreFailure::Busy.into())
    );
    assert_eq!(group.divisor(NetworkSettings::CLOSED).get(), 1);
}

fn tracked() -> NetworkSettings {
    NetworkSettings::new(
        [
            NetworkCapability::OutboundTcp,
            NetworkCapability::HttpTracker,
        ]
        .into(),
        NetworkLimits::new(Some(16), Some(8192), Some(8192)).expect("limits"),
    )
    .expect("route")
}

#[test]
fn a_single_version_covers_a_burst_but_never_overwrites_a_host_restriction() {
    let (_temp, app, _) = crate::fixture::unscheduled();
    let shared = &app.shared;
    let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
    let observed = || network.policy().expect("policy");
    let caps = tracked().capabilities();
    let at = Instant::now();
    let due = at + Duration::from_secs(1);
    let writers = members();
    let before = observed();
    let register = |i, when| {
        shared
            .configuring()
            .expect("members")
            .enter(writers[i], caps, when)
            .expect("writer")
    };
    register(0, at);
    // The coordinator must release configuration if publication is busy.
    // Another confirmation needs that mutex before it can commit.
    thread::scope(|scope| {
        let cache = shared.network.lock().expect("hold publication");
        let (tx, rx) = std::sync::mpsc::channel();
        scope.spawn(move || tx.send(shared.redistribute(due)).expect("report"));
        let answer = rx.recv_timeout(Duration::from_secs(1));
        drop(cache);
        assert_eq!(answer, Ok(Err(StoreFailure::Busy.into())));
        drop(shared.configuring().expect("released configuration"));
    });
    shared.redistribute(due).expect("no host confirmation");
    assert_eq!(observed(), before);
    assert!(shared.network.lock().expect("cache").is_none());
    let one = shared
        .confirm_network(tracked(), Default::default())
        .expect("host");
    register(1, at);
    register(2, at + Duration::from_millis(800));
    assert_eq!(
        shared.redistribute(at + Duration::from_millis(999)),
        Ok(Duration::from_millis(1))
    );
    assert_eq!(observed(), one);
    {
        let _edit = shared.configuring().expect("edit");
        assert_eq!(shared.redistribute(due), Err(StoreFailure::Busy.into()));
    }
    assert_eq!(observed(), one);
    shared.redistribute(due).expect("one transaction");
    let three = observed();
    assert_eq!(
        three.policy().network_version().get(),
        one.policy().network_version().get() + 1
    );
    assert_eq!(three.policy().budget_shares().get(), 3);
    shared.configuring().expect("leave").leave(writers[2], due);
    register(3, due);
    shared
        .redistribute(due + Duration::from_secs(1))
        .expect("same count");
    assert_eq!(observed(), three);

    shared.configuring().expect("leave").leave(writers[3], due);
    let closed = shared
        .confirm_network(NetworkSettings::CLOSED, Default::default())
        .expect("withdraw");
    assert_eq!(closed.policy().budget_shares().get(), 1);
    shared
        .redistribute(due + Duration::from_secs(2))
        .expect("withdrawn");
    assert_eq!(observed(), closed);
    register(4, due);
    shared.stop();
    assert_eq!(
        shared.redistribute(due + Duration::from_secs(3)),
        Err(ProfileError::Closed)
    );
    assert_eq!(observed(), closed);
    shared.announcers.join().expect("join");
    shared.store.close().expect("store");
    shared.lock.cancel_startup().expect("no driver");
}

#[test]
fn only_the_exact_committed_version_can_settle_a_missing_answer() {
    let (_temp, app, _) = crate::fixture::unscheduled();
    let shared = &app.shared;
    let network = Network::new(&*shared.store, shared.store.history(), &shared.scheduler);
    let before = network.policy().expect("initial");
    let mut group = shared.configuring().expect("edit");
    for binding in &members()[..3] {
        group
            .enter(*binding, tracked().capabilities(), Instant::now())
            .expect("member");
    }
    let open = network
        .configure_shared(
            &before,
            tracked(),
            Default::default(),
            group.divisor(tracked()),
        )
        .expect("committed");
    let reconcile = |group: &mut NetworkShares| {
        shared.publish_network(group, &before, tracked(), Default::default())
    };
    assert_eq!(reconcile(&mut group), Ok(open.clone()));
    assert_eq!(reconcile(&mut group), Ok(open.clone()));
    let closed = network
        .configure(&open, NetworkSettings::CLOSED, Default::default())
        .expect("close");
    let reopened = network
        .configure_shared(
            &closed,
            tracked(),
            Default::default(),
            group.divisor(tracked()),
        )
        .expect("same settings");
    assert_ne!(
        open.policy().network_version(),
        reopened.policy().network_version()
    );
    assert_eq!(reconcile(&mut group), Err(StoreFailure::StalePlan.into()));
    assert_eq!(
        shared.check_admission(),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(network.policy().expect("latest"), reopened);
    assert_eq!(*shared.network.lock().expect("not published"), Some(open));
    drop(group);
    shared.announcers.join().expect("join");
    shared.store.close().expect("store");
    shared.lock.cancel_startup().expect("no driver");
}

#[test]
fn an_unsupported_request_cannot_replace_the_last_accepted_network_or_confirm_a_new_open() {
    use NetworkCapability::*;
    let (_sessions, _temp, host, _caller) = profile();
    let limits = NetworkLimits::new(Some(16), Some(65_536), Some(8192)).expect("bounded");
    let valid = NetworkSettings::new([OutboundTcp, HttpTracker].into(), limits).expect("valid");
    let unsupported = NetworkSettings::new(
        [
            OutboundTcp,
            HttpTracker,
            Dht,
            Pex,
            LocalDiscovery,
            Proxy,
            Listen,
        ]
        .into(),
        limits,
    )
    .expect("proposed");
    let read = || {
        Network::new(
            &*host.shared.store,
            host.shared.store.history(),
            &host.shared.scheduler,
        )
        .policy()
        .expect("stored")
    };
    let cached = || host.shared.network.lock().expect("cache").clone();
    for confirmed in [false, true] {
        if confirmed {
            host.configure_network(valid, Default::default())
                .expect("known");
        }
        let before = read();
        assert_eq!(cached(), confirmed.then(|| before.clone()));
        let refusal = host.configure_network(
            unsupported,
            NetworkConditions {
                switching: true,
                ..Default::default()
            },
        );
        assert!(refusal.is_err(), "unsupported request accepted");
        assert_eq!(
            refusal,
            Err(ProfileError::UnsupportedNetwork(
                [LocalDiscovery, Proxy].into()
            ))
        );
        assert_eq!(
            host.network_policy()
                .map(|snapshot| snapshot.policy().settings()),
            Ok(before.policy().settings())
        );
        assert_eq!(read(), before);
        assert_eq!(cached(), confirmed.then_some(before));
    }
    assert_eq!(
        host.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}
