//! A late announcement retains the old observation. Neither a fresh
//! policy nor a new intent can inherit its success or failure.

use super::*;

#[test]
fn only_an_unchanged_route_shares_its_observation_with_an_earlier_worker() {
    let first = (NetworkVersion::INITIAL, ControlVersion::INITIAL);
    let new_policy = (NetworkVersion::new(2).expect("new policy"), first.1);
    let new_intent = (first.0, ControlVersion::new(2).expect("new intent"));
    for next in [first, new_policy, new_intent] {
        let mut route = Route {
            seen: Some(first),
            blocked: true,
            ..Route::default()
        };
        let pending = route.announcements.clone();
        route.prepare_announcements(next);
        assert_eq!(Arc::ptr_eq(&pending, &route.announcements), first == next);
        assert_eq!(
            route.blocker(next),
            (first == next).then_some(TaskBlocker::NetworkConditions)
        );
        route.invalidate();
        assert_eq!(route.blocker(first), None);
        route.prepare_announcements(first);
        assert!(!Arc::ptr_eq(&pending, &route.announcements));
    }
}

#[test]
fn a_recheck_only_reports_network_conditions_when_the_host_excludes_transfer() {
    use crate::fixture::{add, eventually, profile};
    use crate::{ManagedProfile, PrincipalId, ProfileOptions, ShutdownState};
    use ito_domain::{NetworkCapability, NetworkConditions, NetworkLimits};
    use std::{fs, sync::mpsc::sync_channel};

    let timeout = Duration::from_secs(15);
    let settings = NetworkSettings::new(
        [NetworkCapability::OutboundTcp].into(),
        NetworkLimits::new(16, 65_536, 8_192).expect("budget"),
    )
    .expect("transport");
    for switching in [true, false] {
        let (_sessions, temp, mut host, app) = profile();
        let row = add(&app, 2);
        let task = row.task;
        eventually(|| app.completion(task).expect("ready").is_some());
        let paused = app
            .pause(app.request().expect("pause"), task, row.control_version)
            .expect("paused");
        eventually(|| app.task(task).expect("paused").writers().all_paused());
        assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));

        let mut host = ManagedProfile::open(ProfileOptions::new(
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
            send.send((current, observer.blocker(task)))
                .expect("sample");
        }));
        let root = temp.path().join("output");
        let away = temp.path().join("away");
        fs::rename(&root, &away).expect("move root");
        app.resume(app.request().expect("resume"), task, paused.control_version)
            .expect("resume");
        eventually(|| app.blocker(task) == Ok(Some(TaskBlocker::Files)));
        fs::rename(&away, &root).expect("restore root");
        let (current, reason) = receive.recv_timeout(timeout).expect("selection");
        assert!(current.rechecking());
        assert!(current.writers().all_paused());
        assert_eq!(
            reason,
            Ok(switching.then_some(TaskBlocker::NetworkConditions))
        );
        eventually(|| app.completion(task).expect("sealed").is_some());
        assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));
    }
}
