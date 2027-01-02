//! A late announcement retains the old observation. Neither a fresh
//! policy nor a new intent can inherit its success or failure.

mod membership;
mod sharing;
mod start;

use super::*;

fn context() -> NetworkContext {
    NetworkContext {
        build: crate::info::supported_network(),
        driver: Driver::tracker_capabilities(),
        source: NetworkCapabilities::ALL,
        probe: NetworkCapabilities::ALL,
        user: NetworkCapabilities::ALL,
        output_authorized: true,
        privacy: SourcePrivacy::Public,
    }
}

#[test]
fn only_selection_and_control_holds_wait_for_the_writer() {
    use ito_ports::network::NetworkHold;

    let current = (NetworkVersion::INITIAL, ControlVersion::INITIAL);
    for (hold, expected) in [
        (NetworkHold::Selection, RouteFact::Pending),
        (NetworkHold::Control, RouteFact::Pending),
        (
            NetworkHold::Cooldown(Duration::from_secs(1)),
            RouteFact::Restricted,
        ),
        (
            NetworkHold::ListenerUnavailable(Duration::from_secs(1)),
            RouteFact::Restricted,
        ),
        (NetworkHold::ListenerCleanupFailed, RouteFact::Restricted),
        (NetworkHold::Unavailable, RouteFact::Restricted),
        (NetworkHold::Shutdown, RouteFact::Restricted),
    ] {
        let route = Route {
            review: Some((current, Review::deferred(hold), context())),
            ..Route::default()
        };
        assert_eq!(
            route.observed(current, NetworkCapabilities::ALL).0,
            expected
        );
        assert_eq!(
            route
                .observed(current, NetworkCapabilities::ALL)
                .1
                .is_some(),
            expected != RouteFact::Pending
        );
        assert!(route.settled(current));
    }
}

#[test]
fn only_an_unchanged_route_shares_its_observation_with_an_earlier_worker() {
    let first = (NetworkVersion::INITIAL, ControlVersion::INITIAL);
    let new_policy = (NetworkVersion::new(2).expect("new policy"), first.1);
    let new_intent = (first.0, ControlVersion::new(2).expect("new intent"));
    for next in [first, new_policy, new_intent] {
        let mut route = Route {
            review: Some((first, Review::Restricted, context())),
            ..Route::default()
        };
        let pending = route.announcements.clone();
        route.prepare_announcements(next);
        assert_eq!(Arc::ptr_eq(&pending, &route.announcements), first == next);
        assert_eq!(
            crate::status::network(route.observed(next, NetworkCapabilities::ALL).0),
            (first == next).then_some(crate::status::NetworkConditions)
        );
        route.review = Some((next, Review::QuotaExceeded, context()));
        assert!(!route.settled(next));
        assert_eq!(
            crate::status::network(route.observed(next, NetworkCapabilities::ALL).0),
            Some(crate::status::NetworkConditions)
        );
        assert_eq!(
            crate::status::network(route.observed(first, NetworkCapabilities::ALL).0),
            (first == next).then_some(crate::status::NetworkConditions)
        );
        route.invalidate();
        assert_eq!(
            crate::status::network(route.observed(first, NetworkCapabilities::ALL).0),
            None
        );
        assert_eq!(
            crate::status::network(route.observed(next, NetworkCapabilities::ALL).0),
            None
        );
        route.prepare_announcements(first);
        assert!(!Arc::ptr_eq(&pending, &route.announcements));
    }
}

#[test]
fn a_refused_activation_reports_the_current_limit_until_both_writers_fit() {
    use crate::ShutdownState;
    use crate::fixture::{add, eventually, profile};
    use ito_domain::{NetworkCapability, NetworkLimits};
    use ito_ports::network::NetworkSessionStore;

    let (_sessions, _temp, host, app) = profile();
    let writers = [(); 2].map(|()| {
        let task = add(&app, 2).task;
        eventually(|| {
            app.task_view(task)
                .map(|view| view.record.completion())
                .expect("checkpoint")
                .is_some()
        });
        let current = app.task(task).expect("task");
        (task, current.writers().bindings().next().expect("writer"))
    });
    let store = &*app.shared.store;
    for connections in [1, 2] {
        let settings = NetworkSettings::new(
            [
                NetworkCapability::OutboundTcp,
                NetworkCapability::HttpTracker,
            ]
            .into(),
            NetworkLimits::new(Some(connections), Some(65_536), Some(8_192)).expect("budget"),
        )
        .expect("transport");
        let policy = host
            .configure_network(settings, Default::default())
            .expect("confirm");

        // Either writer may win the first connection. Check the reason
        // against each original binding's grant, including after recovery.
        eventually(|| {
            let mut active = 0;
            for (task, binding) in writers {
                let Ok(status) = store.network_status(store.history(), binding) else {
                    return false;
                };
                let Some(record) = &status.latest else {
                    return false;
                };
                if &record.action.policy != policy.policy() || !status.covers(&record.action) {
                    return false;
                }
                let reason = if record.action.needs_activation() {
                    Some(crate::status::NetworkConditions)
                } else {
                    assert_ne!(record.action.settings(), NetworkSettings::CLOSED);
                    active += 1;
                    None
                };
                if app.task_view(task).map(crate::status::obstacle) != Ok(reason) {
                    return false;
                }
            }
            active == connections
        });
    }
    assert_eq!(
        host.shutdown(Duration::from_secs(15)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn a_recheck_only_reports_network_conditions_when_the_host_excludes_transfer() {
    check_reopened_network(false);
}

// Windows pins the registered directory without delete sharing. A live
// root can only be moved out of the way on Unix.
#[cfg(unix)]
#[test]
fn a_returning_root_does_not_mask_or_invent_a_network_restriction() {
    check_reopened_network(true);
}

fn check_reopened_network(move_root: bool) {
    use crate::fixture::{add, eventually, profile};
    use crate::{ManagedProfile, PrincipalId, ProfileOptions, ShutdownState};
    use ito_domain::{NetworkCapability, NetworkConditions, NetworkLimits};
    use std::{fs, sync::mpsc::sync_channel};

    let timeout = Duration::from_secs(15);
    let settings = NetworkSettings::new(
        [NetworkCapability::OutboundTcp].into(),
        NetworkLimits::new(Some(16), Some(65_536), Some(8_192)).expect("budget"),
    )
    .expect("transport");
    for switching in [true, false] {
        let (_sessions, temp, host, app) = profile();
        let row = add(&app, 2);
        let task = row.task;
        eventually(|| {
            app.task_view(task)
                .map(|view| view.record.completion())
                .expect("ready")
                .is_some()
        });
        let paused = app.pause(task, Some(row.control_version)).expect("paused");
        eventually(|| app.task(task).expect("paused").writers().all_paused());
        assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));

        let host = ManagedProfile::open(ProfileOptions::new(
            temp.path().join("db/tasks.db"),
            temp.path().join("output"),
        ))
        .expect("reopen");
        let app = host
            .client(PrincipalId::new(1).expect("principal"))
            .expect("client");
        let conditions = NetworkConditions {
            switching,
            ..Default::default()
        };
        host.configure_network(settings, conditions)
            .expect("confirm");

        // Sample the replacement after route restriction and before
        // accepting its inherited choice. No polling can miss this turn.
        let (send, receive) = sync_channel(1);
        let observer = app.clone();
        *app.shared.before_selection.lock().expect("hook") = Some(Box::new(move || {
            let current = observer.task(task).expect("replacement");
            send.send((
                current,
                observer.task_view(task).map(crate::status::obstacle),
            ))
            .expect("sample");
        }));
        let root = temp.path().join("output");
        let away = temp.path().join("away");
        if move_root {
            fs::rename(&root, &away).expect("move root");
        }
        app.resume(task, Some(paused)).expect("resume");
        if move_root {
            eventually(|| {
                app.task_view(task).map(crate::status::obstacle) == Ok(Some(crate::status::Files))
            });
            fs::rename(&away, &root).expect("restore root");
        }
        let (current, reason) = receive.recv_timeout(timeout).expect("selection");
        assert!(current.rechecking());
        assert!(current.writers().all_paused());
        assert_eq!(
            reason,
            Ok(switching.then_some(crate::status::NetworkConditions))
        );
        eventually(|| {
            app.task(task)
                .expect("sealed")
                .checkpoint_serial()
                .is_some()
        });
        assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
    }
}
