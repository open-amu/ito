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
        assert_eq!(host.network_settings(), Ok(settings));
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
