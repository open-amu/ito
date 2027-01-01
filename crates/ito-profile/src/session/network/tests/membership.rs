//! A registered writer owns no bandwidth until this open permits a route.
//! All torrents here have a tracker-capable driver but no tracker addresses.

mod rates;

use crate::{
    Activity, Binding, ManagedProfile, NetworkCapability, NetworkLimits, NetworkSettings,
    PrincipalId, ProfileClient, ProfileOptions, ShutdownState, StoreFailure, TaskBlocker, TaskId,
    fixture::{add, eventually, profile},
    playback::tests::driver,
};
use ito_domain::NetworkVersion;
use ito_ports::network::{NetworkAction, NetworkDriver, NetworkInspection, NetworkSessionStore};
use std::{sync::mpsc, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(15);

// Return the native slots before the next test enters fixture::sessions.
struct CloseOnPanic<'a>(&'a ManagedProfile);

impl Drop for CloseOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = self.0.shutdown(TIMEOUT);
        }
    }
}

fn share(count: u32) -> NetworkSettings {
    NetworkSettings::new(
        [
            NetworkCapability::OutboundTcp,
            NetworkCapability::HttpTracker,
        ]
        .into(),
        NetworkLimits::new(Some(12 / count), Some(98_304 / count), Some(24_576 / count))
            .expect("slice"),
    )
    .expect("tracked download")
}

fn running(app: &ProfileClient, id: TaskId) -> Binding {
    eventually(|| {
        let current = app.task(id).expect("task");
        current.checkpoint_serial().is_some()
            && !current.rechecking()
            && current
                .writers()
                .bindings()
                .any(|binding| current.writers().binding_paused(binding) == Some(false))
    });
    app.task(id)
        .expect("live")
        .writers()
        .bindings()
        .next()
        .expect("writer")
}

fn unconfirmed(app: &ProfileClient, writer: Binding) {
    let task = writer.attempt.execution.task;
    eventually(|| {
        app.task_view(task).expect("unconfirmed").status.activity
            == Activity::Blocked(TaskBlocker::NetworkConfirmation)
    });
    let store = &app.shared.store;
    let status = store
        .network_status(store.history(), writer)
        .expect("new binding");
    assert!(status.latest.is_none());
}

fn physical(app: &ProfileClient, action: &NetworkAction) -> NetworkSettings {
    let task = action.binding.attempt.execution.task;
    let NetworkInspection::Observed(proof) = driver(app, task).inspect_network(action) else {
        panic!("missing readback");
    };
    assert!(proof.matches(action));
    assert_eq!(proof.connections, Default::default());
    proof.actual
}

#[test]
fn one_eligible_writer_receives_the_entire_profile_budget() {
    let (_sessions, _temp, host, app) = profile();
    let _close = CloseOnPanic(&host);
    let task = add(&app, 2).task;
    let writer = running(&app, task);
    unconfirmed(&app, writer);
    assert_eq!(
        app.task_view(task).expect("unconfirmed").status.network,
        None
    );
    let store = &app.shared.store;
    let status = || {
        store
            .network_status(store.history(), writer)
            .expect("status")
    };
    host.configure_network(share(1), Default::default())
        .expect("enable");
    eventually(|| {
        let current = status();
        current.latest.as_ref().is_some_and(|record| {
            current.covers(&record.action) && record.action.settings() != NetworkSettings::CLOSED
        })
    });
    let action = status().latest.expect("opened").action;
    let actual = physical(&app, &action);
    eventually(|| app.task_view(task).expect("live").status.activity == Activity::Transferring);
    assert_eq!(
        app.task_view(task)
            .expect("no tracker addresses")
            .status
            .discovery,
        crate::Discovery::Off
    );
    eventually(|| {
        app.task_view(task)
            .expect("review")
            .status
            .network
            .is_some_and(|decision| {
                decision.denial(NetworkCapability::HttpTracker)
                    == Some(crate::NetworkDenial::Source)
            })
    });
    let visible = app.task_view(task).expect("no sources");
    let decision = visible.status.network.expect("current policy");
    assert_eq!(decision.network_version(), action.policy.network_version());
    assert_eq!(decision.denial(NetworkCapability::OutboundTcp), None);
    assert_eq!(visible.status.discovery, crate::Discovery::Off);
    assert_eq!(visible.status.activity, Activity::Transferring);
    for feature in NetworkCapability::ALL {
        if !share(1).capabilities().contains(feature) {
            assert_eq!(
                decision.denial(feature),
                Some(crate::NetworkDenial::NotRequested)
            );
        }
    }
    let stream = app.subscribe(crate::Filter::All).expect("subscribe");
    let Some(crate::ListUpdate::Full(rows)) = stream.next(Duration::ZERO).expect("full") else {
        panic!("initial list");
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status.network, Some(decision));
    assert_eq!(rows[0].status.discovery, crate::Discovery::Off);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(actual, share(1));
    assert_eq!(action.policy.budget_shares().get(), 1);
}

#[test]
fn a_private_registration_excludes_public_protocols_without_confusing_a_missing_site_with_a_probe()
{
    use crate::{
        AddOptions, Discovery,
        NetworkCapability::*,
        NetworkDenial, Torrent,
        fixture::{TORRENT, host_id},
    };
    let (_sessions, _temp, host, app) = profile();
    let _close = CloseOnPanic(&host);
    let mut bytes = TORRENT[..TORRENT.len() - 2].to_vec();
    bytes.extend_from_slice(b"7:privatei1eee");
    let torrent = Torrent::parse(&bytes).expect("private metainfo");
    let task = app
        .add(host_id(), &torrent, AddOptions::default())
        .expect("private task")
        .task;
    let binding = running(&app, task);
    let settings = NetworkSettings::new(
        [OutboundTcp, HttpTracker, HttpsTracker, UdpTracker, Ipv6].into(),
        NetworkLimits::new(Some(12), Some(65536), Some(8192)).expect("limits"),
    )
    .expect("policy");
    host.configure_network(settings, Default::default())
        .expect("confirm");
    eventually(|| {
        app.task_view(task)
            .expect("first review")
            .status
            .network
            .is_some_and(|network| network.denial(HttpsTracker) == Some(NetworkDenial::Source))
    });
    let row = app.task_view(task).expect("private review");
    let eligibility = row.status.network.expect("observed");
    assert_eq!(eligibility.denial(HttpTracker), Some(NetworkDenial::Driver));
    assert_eq!(eligibility.denial(UdpTracker), Some(NetworkDenial::Driver));
    assert_eq!(eligibility.denial(OutboundTcp), None);
    assert_eq!(eligibility.denial(Ipv6), None);
    assert_eq!(row.status.discovery, Discovery::Off);
    assert_eq!(row.status.activity, Activity::Transferring);
    let store = &*app.shared.store;
    let action = store
        .network_status(store.history(), binding)
        .expect("current")
        .latest
        .expect("grant")
        .action;
    assert_eq!(
        physical(&app, &action).capabilities(),
        [OutboundTcp, HttpsTracker, Ipv6].into()
    );
    let switching = host
        .configure_network(
            settings,
            crate::NetworkConditions {
                switching: true,
                ..Default::default()
            },
        )
        .expect("restrict");
    eventually(|| {
        let status = app.task_view(task).expect("switching").status;
        status.network.is_some_and(|current| {
            current.network_version() == switching.policy().network_version()
                && [OutboundTcp, HttpTracker, HttpsTracker, UdpTracker, Ipv6]
                    .into_iter()
                    .all(|cap| current.denial(cap) == Some(NetworkDenial::Switching))
        }) && status.activity == Activity::Blocked(TaskBlocker::NetworkConditions)
    });
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

// Sample only one publication. A peer's newer assignment between two
// reads must not make two individually valid observations look simultaneous.
fn settled(app: &ProfileClient, active: &[Binding], closed: &[Binding]) -> NetworkVersion {
    let store = &app.shared.store;
    let snapshot = |binding| {
        store
            .session_snapshot(store.history(), binding)
            .expect("binding")
    };
    let count = u8::try_from(active.len()).expect("session count");
    let mut version = None;
    eventually(|| {
        let first = snapshot(active[0]);
        if first.policy.budget_shares().get() != count || !first.status.settled {
            return false;
        }
        let mut total = [0; 3];
        for &binding in active.iter().chain(closed) {
            let current = snapshot(binding);
            let Some(record) = &current.status.latest else {
                return false;
            };
            let action = &record.action;
            let open = active.contains(&binding);
            if current.policy != first.policy
                || current.status.published != first.status.published
                || !current.status.covers(action)
                || action.needs_activation()
                || (action.settings() == NetworkSettings::CLOSED) == open
            {
                return false;
            }
            assert_eq!(action.policy, first.policy);
            assert_eq!(action.binding, binding);
            assert!(action.permitted(&current.facts));
            let actual = physical(app, action);
            if open {
                assert_eq!(actual, share(u32::from(count)));
                let limits = actual.limits().expect("active budget");
                total[0] += limits.connections();
                total[1] += limits.download().expect("finite download");
                total[2] += limits.upload().expect("finite upload");
            } else {
                assert_eq!(actual, NetworkSettings::CLOSED);
            }
        }
        let end = snapshot(active[0]);
        if first.policy != end.policy || first.status != end.status {
            return false;
        }
        assert_eq!(first.policy.settings(), share(1));
        assert_eq!(first.policy.conditions(), Default::default());
        assert_eq!(total, [12, 98_304, 24_576]);
        version = Some(first.policy.network_version());
        true
    });
    version.expect("settled policy")
}

#[test]
fn pausing_revoking_and_returning_writers_redistribute_the_same_profile_limits() {
    let (_sessions, temp, host, app) = profile();
    let _close = CloseOnPanic(&host);
    let principal = PrincipalId::new(2).expect("second owner");
    let other = host.client(principal).expect("grant");
    let first = add(&app, 2);
    let a = running(&app, first.task);
    let initial = host
        .configure_network(share(1), Default::default())
        .expect("confirm");
    assert_eq!(initial.policy().budget_shares().get(), 1);
    let one = settled(&app, &[a], &[]);
    let second = add(&other, 2);
    let b = running(&other, second.task);
    let two = settled(&app, &[a, b], &[]);
    assert!(two > one);
    let third = add(&app, 2);
    let c = running(&app, third.task);
    let three = settled(&app, &[a, b, c], &[]);
    assert!(three > two);

    let pause = app
        .pause(third.task, Some(third.control_version))
        .expect("pause");
    eventually(|| app.task(third.task).expect("paused").writers().all_paused());
    let paused = settled(&app, &[a, b], &[c]);
    assert!(paused > three);
    host.revoke(principal).expect("revoke");
    assert_eq!(
        other.task(second.task),
        Err(StoreFailure::Unauthorized.into())
    );
    let revoked = settled(&app, &[a], &[b, c]);
    assert!(revoked > paused);
    let restored = host.client(principal).expect("new grant");
    assert_eq!(running(&restored, second.task), b);
    let returned = settled(&app, &[a, b], &[c]);
    assert!(returned > revoked);

    let resumed = app.resume(third.task, Some(pause)).expect("resume");
    assert_eq!(running(&app, third.task), c);
    let resumed_version = settled(&app, &[a, b, c], &[]);
    assert!(resumed_version > returned);
    app.remove(third.task, Some(resumed)).expect("remove");
    eventually(|| app.task(third.task).expect("removed").is_released());
    let last = settled(&app, &[a, b], &[]);
    assert!(last > resumed_version);
    let before = app.task(first.task).expect("original writer");
    assert_eq!(before.control_version(), first.control_version);
    late_exit(&host, &app, [a, b], last);

    let options = ProfileOptions::new(temp.path().join("db/tasks.db"), temp.path().join("output"))
        .expected(host.profile_id());
    let reopened = ManagedProfile::open(options).expect("reopen");
    let _reclose = CloseOnPanic(&reopened);
    let next = reopened.client(app.scope().principal).expect("first owner");
    let second_owner = reopened.client(principal).expect("second owner");
    let new_a = running(&next, first.task);
    let new_b = running(&second_owner, second.task);
    assert_ne!(a.attempt.execution, new_a.attempt.execution);
    assert_ne!(b.attempt.execution, new_b.attempt.execution);
    unconfirmed(&next, new_a);
    unconfirmed(&second_owner, new_b);
    let after = next.task(first.task).expect("same choice");
    assert_eq!(after.control_version(), before.control_version());
    assert_eq!(after.confirmed_selection(), before.confirmed_selection());
    assert_eq!(after.download(), before.download());
    second_owner
        .pause(second.task, Some(second.control_version))
        .expect("pause before confirmation");
    eventually(|| {
        second_owner
            .task(second.task)
            .expect("paused")
            .writers()
            .all_paused()
    });
    reopened
        .configure_network(share(1), Default::default())
        .expect("confirm again");
    assert!(settled(&next, &[new_a], &[new_b]) > last);
    assert_eq!(reopened.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

fn late_exit(
    host: &ManagedProfile,
    app: &ProfileClient,
    writers: [Binding; 2],
    version: NetworkVersion,
) {
    let shared = &app.shared;
    let (entered, waiting) = mpsc::channel();
    shared
        .before_retire
        .set(entered)
        .expect("stop before drain");
    assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
    let (early, release) = waiting.recv_timeout(TIMEOUT).expect("first retirement");
    let (late, held) = waiting.recv_timeout(TIMEOUT).expect("second retirement");
    assert_ne!(early, late);
    let binding = |id| {
        writers
            .iter()
            .find(|b| b.attempt.execution.task == id)
            .copied()
            .expect("original binding")
    };
    drop(release);
    eventually(|| {
        shared.task(early).expect("retired").execution() != binding(early).attempt.execution
    });
    assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
    let current = shared
        .store
        .session_snapshot(shared.store.history(), binding(late))
        .expect("held");
    assert_eq!(current.policy.network_version(), version);
    let action = current.status.latest.expect("existing allocation").action;
    assert_eq!(action.settings().intersect(share(2)), action.settings());
    shared.lock.check().expect("still owns the lock");
    drop(held);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn an_idle_completion_and_a_transport_without_a_peer_source_take_no_network_share() {
    use crate::fixture::SINGLE;
    let (_sessions, _temp, host, app) = profile();
    let _close = CloseOnPanic(&host);
    let active = running(&app, add(&app, 2).task);
    let idle = running(&app, add(&app, 1).task);
    let added = app
        .add(
            crate::fixture::host_id(),
            &crate::Torrent::parse(SINGLE).expect("pure v2"),
            crate::AddOptions::default(),
        )
        .expect("add");
    let public = running(&app, added.task);
    let mut private = SINGLE
        .strip_suffix(b"e12:piece layersdee")
        .expect("info")
        .to_vec();
    private.extend_from_slice(b"7:privatei1ee12:piece layersdee");
    let site = app
        .add(
            crate::fixture::host_id(),
            &crate::Torrent::parse(&private).expect("private v2"),
            crate::AddOptions::default(),
        )
        .expect("private");
    let restricted = running(&app, site.task);
    for (task, expected) in [(added.task, true), (site.task, false)] {
        let caps = driver(&app, task)
            .network_capabilities()
            .expect("registered");
        for source in [
            NetworkCapability::HttpTracker,
            NetworkCapability::Dht,
            NetworkCapability::Pex,
        ] {
            assert_eq!(caps.contains(source), expected, "{source:?}");
        }
        assert!(caps.contains(NetworkCapability::HttpsTracker));
        // A correct piece from a local fixture must never bypass the network gate.
        let current = app.task(task).expect("tracked v2 task");
        assert_eq!(
            driver(&app, task).submit_piece(&current, 0, vec![b'A'; 16_384]),
            Err(ito_libtorrent::DriverError::Invalid)
        );
    }
    host.configure_network(share(1), Default::default())
        .expect("network");
    settled(&app, &[active, public], &[idle, restricted]);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn an_explicit_transport_only_policy_divides_limits_and_never_assigns_a_second_minimum() {
    let (_sessions, _temp, host, app) = profile();
    let _close = CloseOnPanic(&host);
    let a = running(&app, add(&app, 2).task);
    let tcp = |connections, rate| {
        NetworkSettings::new(
            [NetworkCapability::OutboundTcp].into(),
            NetworkLimits::new(Some(connections), Some(rate), Some(rate)).expect("bounds"),
        )
        .expect("transport")
    };
    let store = &*app.shared.store;
    let readback = |binding, policy: &ito_runtime::NetworkSnapshot| {
        let mut result = None;
        eventually(|| {
            let status = store
                .network_status(store.history(), binding)
                .expect("status");
            let Some(record) = &status.latest else {
                return false;
            };
            if &record.action.policy != policy.policy()
                || !status.covers(&record.action)
                || record.action.needs_activation()
            {
                return false;
            }
            result = Some(physical(&app, &record.action));
            true
        });
        result.expect("installed setting")
    };
    let tiny = host
        .configure_network(tcp(1, 8192), Default::default())
        .expect("first");
    assert_eq!(readback(a, &tiny), tcp(1, 8192));
    let b = running(&app, add(&app, 2).task);
    // Selection may still have a confirmed withdrawal from startup.
    // Observe the quota verdict from the next network turn.
    eventually(|| {
        app.task_view(b.attempt.execution.task)
            .expect("quota")
            .status
            .activity
            == Activity::Blocked(TaskBlocker::NetworkConditions)
    });
    assert_eq!(readback(b, &tiny), NetworkSettings::CLOSED);
    assert_eq!(readback(a, &tiny), tcp(1, 8192));
    let both = host
        .configure_network(tcp(2, 8192), Default::default())
        .expect("raise");
    assert_eq!(both.policy().budget_shares().get(), 2);
    for writer in [a, b] {
        assert_eq!(readback(writer, &both), tcp(1, 4096));
    }
    let peer = host
        .configure_network(share(1), Default::default())
        .expect("discover");
    assert_eq!(peer.policy().budget_shares().get(), 2);
    assert_eq!(settled(&app, &[a, b], &[]), peer.policy().network_version());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
