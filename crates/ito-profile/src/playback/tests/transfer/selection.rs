//! Hold a granted choice between delivery and confirmation while the
//! original writer and its payload leases are still live.

use super::*;
use ito_ports::{
    control::{ControlStore, Pending, Progress, Proposal, SelectionControlStore, SelectionDriver},
    files::PayloadLease,
};
use std::{sync::mpsc::sync_channel, time::Instant};

#[test]
fn a_replaced_root_during_selection_reports_files_until_the_same_choice_is_confirmed() {
    let (_sessions, temp, mut host, app) = profile();
    let timeout = Duration::from_secs(10);
    let (input, sources) = Metainfo::extract(METAINFO).expect("two pieces");
    let key = || app.request().expect("key");
    let row = app.create(key(), &input, &sources).expect("create");
    let task = row.task;
    let first = FileId::new(1).expect("first");
    let second = FileId::new(2).expect("second");
    let original = app
        .select(key(), task, row.control_version, &[first])
        .expect("select");
    eventually(|| {
        app.task_view(task)
            .map(|view| view.record.completion())
            .expect("checked")
            .is_some()
    });
    let paused = app
        .pause(key(), task, original.control_version)
        .expect("pause");
    eventually(|| app.task(task).expect("paused").writers().all_paused());

    // Take over one delivery. Let the session resume on inspection only.
    let (ready, scheduled) = sync_channel(0);
    let (proceed, committed) = sync_channel(0);
    *app.shared.before_selection.lock().expect("hook") = Some(Box::new(move || {
        ready.send(()).expect("scheduled");
        committed.recv_timeout(timeout).expect("grant");
    }));
    let request = key();
    let selected = app
        .select(request, task, paused.control_version, &[second])
        .expect("second");
    scheduled.recv_timeout(timeout).expect("selection");
    let before = app.task(task).expect("pending");
    let binding = before.writers().bindings().next().expect("binding");
    let store = &*app.shared.store;
    let history = store.history();
    let snapshot = || store.control_snapshot(history, binding).expect("snapshot");
    let claim = snapshot().claim;
    let proposal = Proposal::for_binding(&before, binding).expect("proposal");
    let (choice, base, payloads) = store
        .selection_files(history, binding, before.latest_selection().expect("choice"))
        .expect("files");
    let lease =
        PayloadLease::acquire(&*app.shared.root().expect("root"), base, payloads).expect("lease");
    let action = store
        .begin_selection(history, proposal, &lease)
        .expect("grant");
    let root = temp.path().join("output");
    let saved = temp.path().join("saved");
    fs::rename(&root, &saved).expect("move original");
    ito_fs::create_private_directory(&root).expect("replacement");
    let sent = driver(&app, task).select(action, &choice, lease.into_handle());
    assert_eq!(
        store.finish_control(history, action, sent),
        Ok(Progress::Uncertain)
    );
    proceed.send(()).expect("inspect");

    // Restore and close the native session before asserting the reason,
    // even if no report arrived.
    let deadline = Instant::now() + timeout;
    while app.task_view(task).map(crate::status::obstacle) != Ok(Some(crate::status::Files))
        && Instant::now() < deadline
    {
        thread::yield_now();
    }
    let reason = app.task_view(task).map(crate::status::obstacle);
    let held = snapshot();
    fs::remove_dir(&root).expect("replacement empty");
    fs::rename(&saved, &root).expect("restore original");
    assert_eq!(held.pending, Some(Pending::Inspect { action, offset: 0 }));
    assert!(!held.retired);
    assert_eq!(held.task.revision(), before.revision());
    assert_eq!(held.task, before);
    assert_eq!(held.claim, claim);

    eventually(|| {
        app.task(task).expect("applied").confirmed_selection() == before.latest_selection()
            && app.task_view(task).map(crate::status::obstacle) == Ok(None)
    });
    let after = snapshot();
    assert_eq!(after.task.execution(), before.execution());
    assert_eq!(after.task.control_version(), selected.control_version);
    assert_eq!(after.task.writers().binding_paused(binding), Some(true));
    assert_eq!(after.pending, None);
    assert_eq!(after.claim, claim);
    assert_eq!(app.receipt(request), Ok(Some(selected)));
    app.remove(key(), task, selected.control_version)
        .expect("remove");
    eventually(|| app.task(task).expect("removed").is_released());
    assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));
    assert_eq!(reason, Ok(Some(crate::status::Files)));
}
