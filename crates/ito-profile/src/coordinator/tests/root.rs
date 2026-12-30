//! A missing output root can delay the next control or retirement.
//! Its return must let the original writer finish the same work.

use super::*;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod descriptors;
mod removal;
mod startup;

fn wait_for_file_blocker(app: &crate::ProfileClient, task: crate::TaskId) {
    // Release the simulated outage even when a regression hides its cause.
    let limit = std::time::Instant::now() + Duration::from_secs(5);
    while app.task_view(task).map(crate::status::obstacle) != Ok(Some(crate::status::Files))
        && std::time::Instant::now() < limit
    {
        std::thread::yield_now();
    }
}

#[test]
fn a_returned_payload_clears_the_file_blocker_before_the_next_periodic_checkpoint() {
    use std::time::Instant;

    let (_sessions, temp, host, app) = profile();
    let row = add(&app, 2);
    let task = row.task;
    eventually(|| {
        app.task_view(task)
            .map(|view| view.record.completion())
            .expect("first sample")
            .is_some()
    });
    let before = app.task(task).expect("running");
    assert!(before.checkpoint_serial().is_some());
    let store = &*app.shared.store;
    let claim = store.manifest(store.history(), task).expect("claim");
    let payload = selected_file(temp.path().join("output").join(claim.name()));
    let away = temp.path().join("moved");
    fs::rename(&payload, &away).expect("move payload");
    let key = || app.request().expect("request");
    let pause = app.pause(key(), task, row.control_version).expect("pause");
    eventually(|| {
        app.task(task).expect("paused").writers().all_paused()
            && app.task_view(task).map(crate::status::obstacle) == Ok(Some(crate::status::Files))
    });
    let request = key();
    let resume = app
        .resume(request, task, pause.control_version)
        .expect("resume");
    eventually(|| {
        !app.task(task).expect("running").writers().all_paused()
            && app.task_view(task).map(crate::status::obstacle) == Ok(Some(crate::status::Files))
    });
    assert_eq!(
        app.task_view(task).map(|view| view.record.completion()),
        Ok(before.completion())
    );
    // Only the payload returns. The initial checkpoint still owns the
    // 30-second interval. Neither an extra sample nor a new writer is needed.
    let running = app.task(task).expect("original binding");
    fs::rename(&away, &payload).expect("return payload");
    let timeout = Duration::from_secs(10);
    let start = Instant::now();
    eventually(|| {
        assert!(
            start.elapsed() < timeout,
            "still waiting for the next checkpoint"
        );
        app.task_view(task).map(crate::status::obstacle)
            == Ok(Some(crate::status::NetworkConfirmation))
    });
    assert_eq!(
        app.task_view(task).map(|view| view.record.completion()),
        Ok(before.completion())
    );
    let after = app.task(task).expect("verified");
    assert_eq!(after, running);
    assert_eq!(after.execution(), before.execution());
    assert_eq!(after.confirmed_selection(), before.confirmed_selection());
    assert_eq!(app.receipt(request), Ok(Some(resume)));
    assert!(store.manifest(store.history(), task) == Ok(claim));
    app.remove(key(), task, resume.control_version)
        .expect("remove");
    eventually(|| app.task(task).expect("released").is_released());
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
}

fn selected_file(folder: std::path::PathBuf) -> std::path::PathBuf {
    fs::read_dir(folder)
        .expect("task folder")
        .map(|entry| entry.expect("member").path())
        .find(|path| {
            path.file_name()
                .expect("member")
                .to_string_lossy()
                .starts_with("payload-")
        })
        .expect("selected file")
}

#[test]
fn an_output_root_returning_after_a_failed_audit_allows_a_clean_close() {
    pause_without_original_root(false);
}

#[test]
fn a_pause_blocked_by_a_replacement_root_reports_files_until_the_original_returns() {
    pause_without_original_root(true);
}

fn pause_without_original_root(replace: bool) {
    let (_sessions, temp, host, app) = profile();
    let row = add(&app, 2);
    let task_id = row.task;
    eventually(|| {
        app.task_view(task_id)
            .map(|view| view.record.completion())
            .expect("sample")
            .is_some_and(|sample| !sample.wanted_complete())
    });
    let original = app.task(task_id).expect("running");
    let root = temp.path().join("output");
    let moved = temp.path().join("elsewhere");
    fs::rename(&root, &moved).expect("move output root");
    if replace {
        ito_fs::create_private_directory(&root).expect("empty replacement");
    }
    let paused = app
        .pause(
            app.request().expect("request"),
            task_id,
            row.control_version,
        )
        .expect("audit paused files");
    wait_for_file_blocker(&app, task_id);
    let blocker = app.task_view(task_id).map(crate::status::obstacle);
    let waiting = app.task(task_id).expect("waiting");
    if replace {
        fs::remove_dir(&root).expect("replacement stayed empty");
    }
    fs::rename(&moved, &root).expect("return output root");
    assert_eq!(blocker, Ok(Some(crate::status::Files)));
    assert!(!waiting.writers().all_paused());
    eventually(|| {
        app.task(task_id).expect("paused").writers().all_paused()
            && app.task_view(task_id).map(crate::status::obstacle) == Ok(None)
    });
    let resumed = app
        .resume(
            app.request().expect("request"),
            task_id,
            paused.control_version,
        )
        .expect("resume");
    eventually(|| {
        let current = app.task(task_id).expect("recovered");
        current.checkpoint_serial().is_some() && !current.writers().all_paused()
    });
    let after = app.task(task_id).expect("live writer");
    assert_eq!(after.control_version(), resumed.control_version);
    assert!(!after.is_released());
    assert_eq!(
        host.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(after.execution(), original.execution());
}

#[test]
fn close_waits_for_the_original_output_root_and_retries_on_the_same_writer() {
    close_without_original_root(false);
}

#[test]
fn close_waits_out_an_empty_replacement_root_on_the_same_writer() {
    close_without_original_root(true);
}

fn close_without_original_root(replace: bool) {
    let (_sessions, temp, host, app) = profile();
    let row = add(&app, 2);
    eventually(|| {
        app.task_view(row.task)
            .map(|view| view.record.completion())
            .expect("sample")
            .is_some()
    });
    let root = temp.path().join("output");
    let moved = temp.path().join("elsewhere");
    fs::rename(&root, &moved).expect("move output root");
    if replace {
        ito_fs::create_private_directory(&root).expect("empty replacement");
    }
    assert_eq!(
        host.shutdown(Duration::from_secs(1)),
        Ok(ShutdownState::TimedOut)
    );
    if replace {
        fs::remove_dir(&root).expect("replacement stayed empty");
    } else {
        assert!(!root.exists());
    }
    fs::rename(&moved, &root).expect("return output root");
    assert_eq!(
        host.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn a_returning_folder_allows_a_parked_writer_to_recheck_without_a_new_command() {
    park_missing_group(false);
}

#[test]
fn a_parked_writer_waits_for_a_missing_payload_before_dispatching_the_inherited_choice() {
    park_missing_group(true);
}

fn park_missing_group(payload_only: bool) {
    let (_sessions, temp, host, app) = profile();
    let first = add(&app, 2);
    let task_id = first.task;
    eventually(|| {
        app.task_view(task_id)
            .map(|view| view.record.completion())
            .expect("sample")
            .is_some()
    });
    for _ in 1..8 {
        let row = add(&app, 2);
        eventually(|| {
            app.task_view(row.task)
                .map(|view| view.record.completion())
                .expect("incomplete")
                .is_some()
        });
    }
    let store = &*app.shared.store;
    let base = store.manifest(store.history(), task_id).expect("claim");
    let folder = temp.path().join("output").join(base.name());
    let group = if payload_only {
        selected_file(folder)
    } else {
        folder
    };
    let moved = temp.path().join("elsewhere");
    fs::rename(&group, &moved).expect("move selected file or folder");
    // Force an audit and let the writer settle the resume before pressure.
    let key = || app.request().expect("key");
    let paused = app
        .pause(key(), task_id, first.control_version)
        .expect("pause");
    eventually(|| {
        app.task_view(task_id).map(crate::status::obstacle) == Ok(Some(crate::status::Files))
    });
    let resumed = app
        .resume(key(), task_id, paused.control_version)
        .expect("resume");
    eventually(|| {
        let active = app.task(task_id).expect("running");
        !active.writers().all_paused()
            && app.task_view(task_id).map(crate::status::obstacle) == Ok(Some(crate::status::Files))
    });
    let ninth = add(&app, 2);
    eventually(|| {
        app.task_view(ninth.task)
            .map(|view| view.record.completion())
            .expect("ninth sample")
            .is_some()
    });
    let held = app.task(task_id).expect("retired");
    assert_eq!(held.creation(), Creation::Ready);
    assert_eq!(held.desired(), Desired::Run);
    assert!(held.inherited_selection() && held.needs_full_recheck());
    assert_eq!(held.control_version(), resumed.control_version);
    assert_eq!(
        app.task_view(task_id).map(crate::status::obstacle),
        Ok(Some(crate::status::Files))
    );
    fs::rename(&moved, &group).expect("return original");
    app.remove(key(), ninth.task, ninth.control_version)
        .expect("free slot");
    eventually(|| {
        let live = app.task(task_id).expect("rechecked");
        !live.rechecking()
            && live.checkpoint_serial().is_some()
            && app
                .task_view(task_id)
                .map(|view| view.record.completion())
                .expect("sample")
                .is_some()
    });
    let current = app.task(task_id).expect("recovered");
    assert_eq!(current.control_version(), held.control_version());
    assert_eq!(current.execution(), held.execution());
    assert_eq!(current.confirmed_selection(), held.latest_selection());
    assert!(
        base == store
            .manifest(store.history(), task_id)
            .expect("same claim")
    );
    assert_eq!(
        host.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn closing_immediately_after_the_root_returns_preserves_a_pause_accepted_while_away() {
    close_with_unsent_pause(false);
}

#[test]
fn closing_before_the_root_returns_preserves_a_pause_accepted_while_away() {
    close_with_unsent_pause(true);
}

fn close_with_unsent_pause(close_early: bool) {
    use crate::{ManagedProfile, PrincipalId, ProfileOptions};

    let (_sessions, temp, host, app) = profile();
    let row = add(&app, 2);
    let task = row.task;
    eventually(|| {
        let running = app.task(task).expect("running");
        running.checkpoint_serial().is_some() && !running.writers().all_paused()
    });
    let before = app.task(task).expect("original writer");
    let root = temp.path().join("output");
    let moved = temp.path().join("elsewhere");
    fs::rename(&root, &moved).expect("move output root");
    let key = app.request().expect("request");
    let paused = app.pause(key, task, row.control_version).expect("pause");
    eventually(|| {
        app.task_view(task).map(crate::status::obstacle) == Ok(Some(crate::status::Files))
    });
    assert!(!app.task(task).expect("unsent").writers().all_paused());
    if close_early {
        assert_eq!(
            host.shutdown(Duration::from_millis(250)),
            Ok(ShutdownState::TimedOut)
        );
        assert!(!root.exists());
    }
    fs::rename(&moved, &root).expect("return original root");
    let timeout = Duration::from_secs(10);
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
    let host = ManagedProfile::open(ProfileOptions::new(temp.path().join("db/tasks.db"), root))
        .expect("reopen in the same process");
    let app = host
        .client(PrincipalId::new(1).expect("principal"))
        .expect("client");
    let held = app.task(task).expect("successor");
    assert_ne!(held.execution(), before.execution());
    assert_eq!(held.desired(), Desired::Paused);
    assert_eq!(held.control_version(), paused.control_version);
    assert_eq!(held.latest_selection(), before.confirmed_selection());
    assert!(held.needs_full_recheck());
    assert_eq!(held.checkpoint_serial(), None);
    assert_eq!(app.pause(key, task, row.control_version), Ok(paused));
    app.resume(app.request().expect("resume"), task, held.control_version())
        .expect("resume");
    eventually(|| {
        let running = app.task(task).expect("resumed");
        running.checkpoint_serial().is_some() && !running.writers().all_paused()
    });
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
}
