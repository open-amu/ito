//! A stop lookup commits even when no child changed. Its own notification
//! must not prompt another lookup before the retry deadline.

use super::*;
use ito_engine::drive::{DriveAction, DriveSchedule, DriveStep, plan_drive};
use ito_ports::{
    clock::MonotonicClock,
    control::{ActionKind, Pending, Progress},
    watch::WatchStore,
};
use std::{cell::Cell, time::Duration};

struct Clock(Duration);

impl MonotonicClock for Clock {
    fn elapsed(&self) -> Duration {
        self.0
    }
}

#[test]
fn an_unfinished_stop_bounds_commits_even_when_every_commit_wakes_the_session() {
    let (db, host, client, binding) = setup();
    remove(&host, client, binding);
    let task = binding.attempt.execution.task;
    let removed = host.snapshot(client.scope, task);
    let before = db.totals();
    let sent = Cell::new(None);
    let inspections = Cell::new(0);
    let driver = Driver {
        session: host.session,
        answer: |action: Action, inspect: bool| {
            assert_eq!(action.kind, ActionKind::Stop);
            if inspect {
                assert_eq!(sent.get(), Some(action));
                inspections.set(inspections.get() + 1);
            } else {
                assert_eq!(sent.replace(Some(action)), None);
            }
            let open = Child {
                closed: false,
                detached: false,
                ..complete(91, 1)
            };
            report(action, Outcome::stopping(vec![open]))
        },
    };
    let controls = host.controls(&driver);
    let mut schedule = DriveSchedule::default();
    let mut clock = Clock(Duration::ZERO);
    // With one writer and no explicit wake or shutdown, each successful
    // transaction advances the SQLite notification generation once.
    let generation = || host.store.register().expect("arm before reading");
    let initial = generation();
    let mut calls = Vec::new();
    while clock.elapsed() <= Duration::from_secs(5) {
        let registered = generation();
        let current = host.snapshot(client.scope, task);
        let control_version = current.control_version();
        let step = plan_drive(
            &schedule,
            control_version,
            clock.elapsed(),
            false,
            &[DriveAction::Control],
        );
        match step {
            DriveStep::Run(DriveAction::Control) => {
                assert_ne!(
                    calls.last(),
                    Some(&clock.elapsed().as_millis()),
                    "self-wake"
                );
                calls.push(clock.elapsed().as_millis());
                let progress = controls.drive(binding).expect("stop or inspect");
                assert_eq!(progress, Progress::Stopping);
                let commits = generation() - registered;
                assert_eq!(commits, if calls.len() == 1 { 2 } else { 1 });
                schedule.record(
                    control_version,
                    DriveAction::Control,
                    progress.into(),
                    clock.elapsed(),
                );
            }
            DriveStep::Wait(delay) => {
                assert!(!delay.is_zero());
                // Other notifications arrive every 10 ms even after the
                // session's own commit has already caused an immediate wake.
                clock.0 += delay.min(Duration::from_millis(10));
            }
            DriveStep::Run(other) => panic!("unexpected action {other:?}"),
        }
        schedule.wake();
    }
    assert_eq!(
        calls,
        [0, 10, 30, 70, 150, 310, 630, 1270, 2270, 3270, 4270]
    );
    assert_eq!(generation() - initial, 12);
    assert_eq!(inspections.get(), 10);
    let snapshot = host
        .store
        .control_snapshot(host.history, binding)
        .expect("pending");
    let action = sent.get().expect("one stop");
    assert_eq!(
        snapshot.pending,
        Some(Pending::Inspect { action, offset: 0 })
    );
    assert!(!snapshot.retired);
    assert_eq!(snapshot.task, removed);
    assert_eq!(db.totals(), before);
    assert_eq!(db.stops(), [binding.id.get()]);
    assert_eq!(count(&db, "SELECT count(*) FROM control_actions"), 1);
    assert_eq!(count(&db, "SELECT count(*) FROM control_children"), 1);
}
