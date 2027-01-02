//! Both tasks share a finite peer budget independently of each rate.
//! Observe a complete publication through the same registered writers.

use super::*;
use crate::{TaskEdit, TaskLimits};

fn routes(total: u32, down: Option<u32>, up: Option<u32>) -> NetworkSettings {
    NetworkSettings::new(
        share(1).capabilities(),
        NetworkLimits::new(Some(total), down, up).expect("totals"),
    )
    .expect("transport")
}

fn read(app: &ProfileClient, writers: [Binding; 2], expected: [NetworkSettings; 2]) {
    let store = &app.shared.store;
    eventually(|| {
        let current = store
            .session_snapshot(store.history(), writers[0])
            .expect("policy");
        if current.policy.budget_shares().get() != 2 || !current.status.settled {
            return false;
        }
        for (binding, allocation) in writers.into_iter().zip(expected) {
            let snapshot = store
                .session_snapshot(store.history(), binding)
                .expect("same writer");
            let Some(record) = &snapshot.status.latest else {
                return false;
            };
            let action = &record.action;
            if action.policy != current.policy
                || !snapshot.status.covers(action)
                || action.needs_activation()
                || action.settings() != allocation
                || action.control_version != snapshot.facts.task.control_version()
            {
                return false;
            }
            assert!(!snapshot.facts.task.rechecking());
            assert_eq!(action.binding, binding);
            assert_eq!(physical(app, action), allocation);
        }
        true
    });
}

#[test]
fn live_rate_replacements_preserve_both_writers_and_the_other_direction() {
    let (_sessions, _temp, host, app) = profile();
    let _close = CloseOnPanic(&host);
    let writers = [2, 2].map(|file| running(&app, add(&app, file).task));
    let task = writers[0].attempt.execution.task;
    let full = routes(12, None, None);
    let half = routes(6, None, None);
    host.configure_network(full, Default::default())
        .expect("authorize");
    read(&app, writers, [half; 2]);
    let cap = TaskLimits::new(None, Some(2048), Some(8192)).expect("task");
    let version = app
        .configure_task(task, TaskEdit::Limits(cap), None)
        .expect("cap");
    assert_eq!(
        app.configure_task(task, TaskEdit::Limits(cap), None),
        Ok(version)
    );
    read(&app, writers, [routes(6, Some(2048), Some(8192)), half]);
    for (down, up) in [(None, Some(1024)), (Some(4096), None), (None, None)] {
        let settings = routes(12, down, up);
        host.configure_network(settings, Default::default())
            .expect("replace");
        assert_eq!(
            host.network_policy()
                .map(|snapshot| snapshot.policy().settings()),
            Ok(settings)
        );
        read(
            &app,
            writers,
            [
                routes(6, Some(2048), Some(if up.is_some() { 512 } else { 8192 })),
                routes(6, down.map(|n| n / 2), up.map(|n| n / 2)),
            ],
        );
    }
    app.configure_task(task, TaskEdit::Limits(TaskLimits::default()), Some(version))
        .expect("release");
    read(&app, writers, [half; 2]);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn live_peer_ceilings_do_not_replace_or_recheck_either_writer() {
    let (_sessions, _temp, host, app) = profile();
    let _close = CloseOnPanic(&host);
    let writers = [2, 2].map(|file| running(&app, add(&app, file).task));
    let task = writers[0].attempt.execution.task;
    let request =
        NetworkSettings::new(share(1).capabilities(), NetworkLimits::default()).expect("traffic");
    let initial = host
        .configure_network(request, Default::default())
        .expect("authorize");
    let limits = initial.policy().settings().limits().expect("budget");
    assert_eq!(limits.requested_connections(), 500);
    let half = limits.connections() / 2;
    let ordinary = routes(half.min(100), None, None);
    read(&app, writers, [ordinary; 2]);
    let cap = TaskLimits::new(Some(200), None, None).expect("maximum");
    let version = app
        .configure_task(task, TaskEdit::Limits(cap), None)
        .expect("raise");
    let pair = [routes(half.min(200), None, None), ordinary];
    read(&app, writers, pair);
    for settings in [routes(99, None, None), request] {
        let confirmed = host
            .configure_network(settings, Default::default())
            .expect("replace");
        let replay = host
            .configure_network(settings, Default::default())
            .expect("repeat");
        assert_eq!(replay.policy(), confirmed.policy());
        let divided = confirmed
            .policy()
            .settings()
            .limits()
            .expect("confirmed")
            .connections()
            / 2;
        read(
            &app,
            writers,
            [
                routes(divided.min(200), None, None),
                routes(divided.min(100), None, None),
            ],
        );
    }
    let lower = TaskLimits::new(Some(1), None, None).expect("lower");
    let next = app
        .configure_task(task, TaskEdit::Limits(lower), Some(version))
        .expect("tighten");
    read(&app, writers, [routes(1, None, None), ordinary]);
    app.configure_task(task, TaskEdit::Limits(TaskLimits::default()), Some(next))
        .expect("clear");
    read(&app, writers, [ordinary; 2]);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
