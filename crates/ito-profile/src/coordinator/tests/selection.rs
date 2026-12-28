//! A user command can change the binding action after scheduling but
//! before the second read that grants a selection.

use super::*;
use ito_ports::control::ControlStore;
use std::sync::mpsc::sync_channel;

#[test]
fn a_pause_before_the_selection_grant_keeps_the_writer_and_confirms_the_choice_paused() {
    interrupt_selection(false);
}

#[test]
fn removal_before_the_selection_grant_stops_the_writer_without_confirming_the_choice() {
    interrupt_selection(true);
}

fn interrupt_selection(remove: bool) {
    let (_sessions, _temp, mut host, app) = profile();
    let timeout = Duration::from_secs(10);
    let (ready, scheduled) = sync_channel(0);
    let (proceed, committed) = sync_channel(0);
    *app.shared.before_selection.lock().expect("hook") = Some(Box::new(move || {
        ready.send(()).expect("scheduled");
        committed.recv_timeout(timeout).expect("command");
    }));
    let row = add(&app, 2);
    scheduled.recv_timeout(timeout).expect("selection");
    let task = row.task;
    let before = app.task(task).expect("bound");
    let binding = before.writers().bindings().next().expect("writer");
    let store = &*app.shared.store;
    let claim = store.manifest(store.history(), task).expect("claim");
    let key = app.request().expect("command");
    let receipt = if remove {
        app.remove(key, task, row.control_version)
    } else {
        app.pause(key, task, row.control_version)
    }
    .expect("committed");
    assert_eq!(receipt.revision.get(), before.revision().get() + 1);
    let snapshot = store
        .control_snapshot(store.history(), binding)
        .expect("control");
    assert!(snapshot.pending.is_none());
    assert_eq!(snapshot.task.confirmed_selection(), None);
    proceed.send(()).expect("second read");
    eventually(|| {
        let blocker = app.blocker(task).expect("status");
        assert!(
            !matches!(blocker, Some(TaskBlocker::Backend | TaskBlocker::ExitProof)),
            "{blocker:?}"
        );
        let current = app.task(task).expect("current");
        if remove {
            current.is_released()
        } else {
            current.writers().binding_paused(binding) == Some(true)
                && current.confirmed_selection().is_some()
        }
    });
    let after = app.task(task).expect("settled");
    assert_eq!(after.execution(), before.execution());
    assert_eq!(after.control_version(), receipt.control_version);
    assert_eq!(app.receipt(key), Ok(Some(receipt)));
    if remove {
        assert_eq!(after.desired(), Desired::Removed);
        assert_eq!(after.confirmed_selection(), None);
    } else {
        assert_eq!(after.desired(), Desired::Paused);
        assert_eq!(after.confirmed_selection(), before.latest_selection());
        assert!(store.manifest(store.history(), task) == Ok(claim));
        app.remove(app.request().expect("key"), task, after.control_version())
            .expect("remove");
        eventually(|| app.task(task).expect("removed").is_released());
    }
    assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));
}
