//! Removal can lose the root again after the stop has already committed.
//! Keep the claim until the final exclusive drain on the original group.

use super::*;
use crate::{ManagedProfile, PrincipalId, ProfileOptions};
use ito_ports::control::ControlStore;

#[test]
fn losing_the_root_after_a_confirmed_stop_delays_release_and_allows_clean_close() {
    release_without_original_root(false);
}

#[test]
fn an_empty_replacement_root_after_a_confirmed_stop_delays_release_and_allows_clean_close() {
    release_without_original_root(true);
}

fn release_without_original_root(replace: bool) {
    let (_sessions, temp, host, app) = profile();
    let row = add(&app, 2);
    let task = row.task;
    eventually(|| {
        app.task_view(task)
            .map(|view| view.record.completion())
            .expect("sample")
            .is_some()
    });
    let store = &*app.shared.store;
    let history = store.history();
    let binding = app
        .task(task)
        .expect("active")
        .writers()
        .bindings()
        .next()
        .expect("writer");
    let snapshot = || store.control_snapshot(history, binding).expect("control");
    let group = store.manifest(history, task).expect("group");
    let pin = app
        .shared
        .output(task)
        .expect("root")
        .root
        .guard_payloads(&group)
        .expect("hold drain");
    let root = temp.path().join("output");
    let saved = temp.path().join("saved");
    // Begin shutdown with the stop outstanding. The original session
    // must still own the drain when the second outage starts.
    fs::rename(&root, &saved).expect("defer stop");
    let key = crate::fixture::next_window(&app);
    let removed = app.remove(task, Some(row.control_version)).expect("remove");
    // Stopping can be visible before the worker has even tried the
    // original root. Wait for the failed stop attempt on this intent.
    eventually(|| {
        app.task_view(task).map(|view| view.status.activity)
            == Ok(crate::Activity::Blocked(crate::status::Files))
    });
    assert!(!snapshot().retired);
    assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
    fs::rename(&saved, &root).expect("allow stop");
    eventually(|| snapshot().retired);
    let stopped = snapshot();
    assert!(!stopped.task.is_released());
    assert_eq!(stopped.pending, None);
    fs::rename(&root, &saved).expect("defer release");
    if replace {
        ito_fs::create_private_directory(&root).expect("empty replacement");
    }
    pin.close();
    assert_eq!(
        host.shutdown(Duration::from_secs(1)),
        Ok(ShutdownState::TimedOut)
    );
    let held = snapshot();
    assert!(held.retired);
    assert_eq!(held.task, stopped.task);
    assert_eq!(held.claim, stopped.claim);
    assert_eq!(held.pending, None);

    if replace {
        fs::remove_dir(&root).expect("replacement stayed empty");
    }
    fs::rename(saved, &root).expect("permit drain");
    let timeout = Duration::from_secs(10);
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
    let host = ManagedProfile::open(ProfileOptions::new(temp.path().join("db/tasks.db"), root))
        .expect("reopen in the same process");
    let app = host
        .client(PrincipalId::new(1).expect("principal"))
        .expect("client");
    let released = app.task(task).expect("removed");
    assert!(released.is_released());
    assert_eq!(released.execution(), stopped.task.execution());
    assert_eq!(released.control_version(), removed);
    assert_eq!(
        crate::fixture::receipt(&app, key)
            .expect("original")
            .control_version,
        removed
    );
    assert_eq!(app.remove(task, None), Ok(removed));
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
}
