//! A missing output root can delay the next control or retirement.
//! Its return must let the original writer finish the same work.

use super::*;

mod removal;
mod startup;

#[test]
fn an_output_root_returning_after_a_failed_audit_allows_a_clean_close() {
    let (_sessions, temp, mut host, app) = profile();
    let row = add(&app, 2);
    let task_id = row.task;
    eventually(|| {
        app.completion(task_id)
            .expect("sample")
            .is_some_and(|sample| !sample.wanted_complete())
    });
    let original = app.task(task_id).expect("running");
    let root = temp.path().join("output");
    let moved = temp.path().join("elsewhere");
    fs::rename(&root, &moved).expect("move output root");
    let paused = app
        .pause(
            app.request().expect("request"),
            task_id,
            row.control_version,
        )
        .expect("audit paused files");
    eventually(|| {
        matches!(
            app.blocker(task_id),
            Ok(Some(TaskBlocker::Files | TaskBlocker::Backend))
        )
    });
    fs::rename(&moved, &root).expect("return output root");
    eventually(|| app.blocker(task_id) != Ok(Some(TaskBlocker::Files)));
    let resumed = app
        .resume(
            app.request().expect("request"),
            task_id,
            paused.control_version,
        )
        .expect("resume");
    eventually(|| {
        app.task(task_id)
            .expect("recovered")
            .checkpoint_serial()
            .is_some()
            && app.completion(task_id).expect("new sample").is_some()
    });
    let after = app.task(task_id).expect("live writer");
    assert_eq!(after.control_version(), resumed.control_version);
    assert!(!after.is_released());
    assert_eq!(
        host.close(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(after.execution(), original.execution());
}

#[test]
fn close_waits_for_the_original_output_root_and_retries_on_the_same_writer() {
    let (_sessions, temp, mut host, app) = profile();
    let row = add(&app, 2);
    eventually(|| app.completion(row.task).expect("sample").is_some());
    let root = temp.path().join("output");
    let moved = temp.path().join("elsewhere");
    fs::rename(&root, &moved).expect("move output root");
    assert_eq!(
        host.close(Duration::from_secs(1)),
        Ok(ShutdownState::TimedOut)
    );
    assert!(!root.exists());
    fs::rename(&moved, &root).expect("return output root");
    assert_eq!(
        host.close(Duration::from_secs(10)),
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
    let (_sessions, temp, mut host, app) = profile();
    let first = add(&app, 2);
    let task_id = first.task;
    eventually(|| app.completion(task_id).expect("sample").is_some());
    for _ in 1..8 {
        let row = add(&app, 2);
        eventually(|| app.completion(row.task).expect("incomplete").is_some());
    }
    let store = &*app.shared.store;
    let base = store.manifest(store.history(), task_id).expect("claim");
    let folder = temp.path().join("output").join(base.name());
    let group = if payload_only {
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
    eventually(|| app.blocker(task_id) == Ok(Some(TaskBlocker::Files)));
    let resumed = app
        .resume(key(), task_id, paused.control_version)
        .expect("resume");
    eventually(|| {
        let active = app.task(task_id).expect("running");
        !active.writers().all_paused() && app.blocker(task_id) == Ok(Some(TaskBlocker::Files))
    });
    let ninth = add(&app, 2);
    eventually(|| app.completion(ninth.task).expect("ninth sample").is_some());
    let held = app.task(task_id).expect("retired");
    assert_eq!(held.creation(), Creation::Ready);
    assert_eq!(held.desired(), Desired::Run);
    assert!(held.inherited_selection() && held.needs_full_recheck());
    assert_eq!(held.control_version(), resumed.control_version);
    assert_eq!(app.blocker(task_id), Ok(Some(TaskBlocker::Files)));
    fs::rename(&moved, &group).expect("return original");
    app.remove(key(), ninth.task, ninth.control_version)
        .expect("free slot");
    eventually(|| {
        let live = app.task(task_id).expect("rechecked");
        !live.rechecking()
            && live.checkpoint_serial().is_some()
            && app.completion(task_id).expect("sample").is_some()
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
        host.close(Duration::from_secs(10)),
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

    let (_sessions, temp, mut host, app) = profile();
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
    eventually(|| app.blocker(task) == Ok(Some(TaskBlocker::Files)));
    assert!(!app.task(task).expect("unsent").writers().all_paused());
    if close_early {
        assert_eq!(
            host.close(Duration::from_millis(250)),
            Ok(ShutdownState::TimedOut)
        );
        assert!(!root.exists());
    }
    fs::rename(&moved, &root).expect("return original root");
    let timeout = Duration::from_secs(10);
    assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));
    let mut host = ManagedProfile::open(ProfileOptions::new(temp.path().join("db/tasks.db"), root))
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
    assert_eq!(host.close(timeout), Ok(ShutdownState::Clean));
}
