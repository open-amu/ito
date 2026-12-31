//! Both the user intent and the output root can change after scheduling
//! but before the second read that grants a selection.

use super::*;
use ito_ports::control::ControlStore;
use std::sync::mpsc::{SyncSender, sync_channel};

#[test]
fn a_pause_before_the_selection_grant_keeps_the_writer_and_confirms_the_choice_paused() {
    interrupt_selection(false);
}

#[test]
fn removal_before_the_selection_grant_stops_the_writer_without_confirming_the_choice() {
    interrupt_selection(true);
}

fn before_grant(
    app: &crate::ProfileClient,
    timeout: Duration,
) -> (crate::AddReceipt, SyncSender<()>) {
    let (ready, scheduled) = sync_channel(0);
    let (proceed, committed) = sync_channel(0);
    *app.shared.before_selection.lock().expect("hook") = Some(Box::new(move || {
        ready.send(()).expect("scheduled");
        committed.recv_timeout(timeout).expect("command");
    }));
    let row = add(app, 2);
    scheduled.recv_timeout(timeout).expect("selection");
    (row, proceed)
}

fn interrupt_selection(remove: bool) {
    let (_sessions, _temp, host, app) = profile();
    let timeout = Duration::from_secs(10);
    let (row, proceed) = before_grant(&app, timeout);
    let task = row.task;
    let before = app.task(task).expect("bound");
    let binding = before.writers().bindings().next().expect("writer");
    let store = &*app.shared.store;
    let claim = store.manifest(store.history(), task).expect("claim");
    let key = crate::fixture::next_window(&app);
    let changed = if remove {
        app.remove(task, Some(row.control_version))
    } else {
        app.pause(task, Some(row.control_version))
    }
    .expect("committed");
    let receipt = crate::fixture::receipt(&app, key).expect("receipt");
    assert_eq!(receipt.control_version, changed);
    assert_eq!(receipt.revision.get(), before.revision().get() + 1);
    let snapshot = store
        .control_snapshot(store.history(), binding)
        .expect("control");
    assert!(snapshot.pending.is_none());
    assert_eq!(snapshot.task.confirmed_selection(), None);
    proceed.send(()).expect("second read");
    eventually(|| {
        let blocker = app
            .task_view(task)
            .map(crate::status::obstacle)
            .expect("status");
        assert!(
            !matches!(
                blocker,
                Some(crate::status::Backend | crate::status::ExitProof)
            ),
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
    assert_eq!(crate::fixture::receipt(&app, key), Some(receipt));
    if remove {
        assert_eq!(after.desired(), Desired::Removed);
        assert_eq!(after.confirmed_selection(), None);
    } else {
        assert_eq!(after.desired(), Desired::Paused);
        assert_eq!(after.confirmed_selection(), before.latest_selection());
        assert!(store.manifest(store.history(), task) == Ok(claim));
        app.remove(task, Some(after.control_version()))
            .expect("remove");
        eventually(|| app.task(task).expect("removed").is_released());
    }
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
}

#[cfg(unix)]
#[test]
fn an_empty_replacement_root_before_the_selection_grant_preserves_the_original_choice() {
    let (_sessions, temp, host, app) = profile();
    let timeout = Duration::from_secs(10);
    let (row, proceed) = before_grant(&app, timeout);
    let task = row.task;
    let before = app.task(task).expect("bound");
    let binding = before.writers().bindings().next().expect("writer");
    let store = &*app.shared.store;
    let snapshot = || {
        store
            .control_snapshot(store.history(), binding)
            .expect("control")
    };
    let original = snapshot();
    assert!(before.latest_selection().is_some());
    assert_eq!(before.confirmed_selection(), None);
    assert_eq!(original.pending, None);

    let root = temp.path().join("output");
    let saved = temp.path().join("saved");
    fs::rename(&root, &saved).expect("move output root");
    ito_fs::create_private_directory(&root).expect("empty replacement");
    proceed.send(()).expect("second read");
    eventually(|| {
        let blocker = app
            .task_view(task)
            .map(crate::status::obstacle)
            .expect("status");
        assert!(
            !matches!(
                blocker,
                Some(crate::status::Backend | crate::status::ExitProof)
            ),
            "{blocker:?}"
        );
        blocker == Some(crate::status::Files)
    });
    let held = snapshot();
    assert_eq!(held.pending, None);
    assert!(!held.retired);
    assert_eq!(held.task.revision(), before.revision());
    assert_eq!(held.task, before);
    assert_eq!(held.claim, original.claim);

    fs::remove_dir(&root).expect("replacement stayed empty");
    fs::rename(&saved, &root).expect("restore original");
    eventually(|| {
        app.task(task).expect("live writer").confirmed_selection() == before.latest_selection()
            && app
                .task_view(task)
                .map(|view| view.record.completion())
                .expect("sample")
                .is_some()
    });
    let after = snapshot();
    assert_eq!(after.task.execution(), before.execution());
    assert_eq!(after.task.control_version(), row.control_version);
    assert_eq!(after.claim, original.claim);
    app.remove(task, Some(row.control_version)).expect("remove");
    eventually(|| app.task(task).expect("removed").is_released());
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
}

#[test]
fn pausing_a_queued_task_delivers_idle_for_the_new_intent_once() {
    use crate::{
        Activity, Filter, ListUpdate, WaitReason,
        coordinator::{Parked, Report, Slots, admission},
    };
    let (_temp, app, row) = crate::fixture::unscheduled();
    let shared = &app.shared;
    let task = row.task;
    let mut slots = Slots::default();
    slots.defer(shared, &app.task(task).expect("waiting"), Parked::Capacity);
    let stream = app.subscribe(Filter::Task(task)).expect("subscribe");
    let Some(ListUpdate::Full(rows)) = stream.next(Duration::ZERO).expect("baseline") else {
        panic!("missing queued task");
    };
    let [queued] = rows.as_slice() else {
        panic!("one queued task");
    };
    assert_eq!(queued.record.task, task);
    assert_eq!(queued.record.revision, row.revision);
    assert_eq!(
        queued.status.activity,
        Activity::Waiting(WaitReason::Capacity)
    );
    let mut after = 0;
    let reports = shared.parking.recent().since(&mut after);
    assert_eq!(after, 1);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].key.revision, row.revision);
    let key = crate::fixture::next_window(&app);
    let control_version = app.pause(task, Some(row.control_version)).expect("pause");
    let paused = crate::fixture::receipt(&app, key).expect("pause receipt");
    assert_eq!(paused.control_version, control_version);
    let next = shared.delivery_snapshot(task).expect("new intent");
    assert_eq!(
        admission::assign(
            &mut slots,
            shared,
            &next,
            crate::coordinator::Admission::Direct
        ),
        Ok(None)
    );
    assert_eq!(shared.parking.get(&next.task), Report::Idle);
    let Some(ListUpdate::Changed(rows)) = stream.next(Duration::ZERO).expect("pause") else {
        panic!("missing pause");
    };
    let [update] = rows.as_slice() else {
        panic!("one idle update");
    };
    assert_eq!(update.record.task, task);
    assert_eq!(update.record.control_version, paused.control_version);
    assert_eq!(update.status.activity, Activity::Idle);
    assert_eq!(update.record.revision, paused.revision);
    assert_eq!(
        update.record.sequence.get(),
        queued.record.sequence.get() + 1
    );
    assert_eq!(update, &app.task_view(task).expect("paused"));
    let reports = shared.parking.recent().since(&mut after);
    assert_eq!(after, 2);
    assert_eq!(reports.len(), 1);
    assert_eq!(
        reports[0].key,
        ito_ports::watch::StatusKey::from(&next.task)
    );
    assert_eq!(
        reports[0].at(std::time::Instant::now()).activity,
        Activity::Idle
    );

    // The first stream may still be waiting to deliver the observation
    // after the durable pause. A fresh full list consumes it immediately.
    let current = app.subscribe(Filter::Task(task)).expect("fresh stream");
    let Some(ListUpdate::Full(rows)) = current.next(Duration::ZERO).expect("current list") else {
        panic!("missing paused task");
    };
    assert_eq!(rows.as_slice(), std::slice::from_ref(update));
    assert_eq!(
        admission::assign(
            &mut slots,
            shared,
            &next,
            crate::coordinator::Admission::Direct
        ),
        Ok(None)
    );
    assert!(shared.parking.recent().since(&mut after).is_empty());
    assert_eq!(after, 2);
    for _ in 0..2 {
        assert!(
            current
                .next(Duration::ZERO)
                .expect("no duplicate")
                .is_none()
        );
    }
    current.cancel();
    stream.cancel();
    shared.stop();
    shared.announcers.join().expect("join");
    shared.store.close().expect("close");
    shared.lock.cancel_startup().expect("no driver registered");
}
