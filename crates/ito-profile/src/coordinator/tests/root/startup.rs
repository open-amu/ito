//! Move the root after the grant, before the native writer can issue
//! its first flush. No payload mapping or checkpoint can exist yet.

use super::*;
use crate::{ManagedProfile, PrincipalId, ProfileClient, ProfileOptions};

fn interrupt(app: &ProfileClient, path: &std::path::Path) {
    let root = path.join("output");
    let saved = path.join("elsewhere");
    *app.shared.before_create.lock().expect("hook") = Some(Box::new(move || {
        fs::rename(root, saved).expect("move root after pinning");
    }));
}

#[test]
fn a_new_task_keeps_its_first_choice_when_the_root_disappears_before_the_first_flush() {
    startup(false);
}

#[test]
fn a_reopened_task_can_finish_after_losing_the_root_before_its_first_flush() {
    startup(true);
}

// A completed successor has no reason to touch the root until a reader
// requests its selected file. Keep the startup interruption on that path.
fn request_session(app: &ProfileClient, task: crate::TaskId) {
    let file = FileId::new(1).expect("empty file");
    assert!(matches!(
        app.open_reader(task, file, Duration::ZERO),
        Err(ProfileError::Storage(StoreFailure::Busy))
    ));
}

fn startup(reopen: bool) {
    let (_sessions, temp, mut host, mut app) = profile();
    let root = temp.path().join("output");
    let options = ProfileOptions::new(temp.path().join("db/tasks.db"), &root);
    let client = |host: &ManagedProfile| {
        host.client(PrincipalId::new(1).expect("principal"))
            .expect("client")
    };
    let timeout = Duration::from_secs(10);
    let row = if reopen {
        let row = add(&app, 1);
        eventually(|| {
            app.task_view(row.task)
                .map(|view| view.record.completion())
                .expect("completion")
                .is_some_and(|c| c.wanted_complete())
        });
        let paused = app
            .pause(app.request().expect("key"), row.task, row.control_version)
            .expect("pause");
        assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
        host = ManagedProfile::open(options.clone()).expect("open");
        app = client(&host);
        let retained = app.task(row.task).expect("retired");
        assert!(retained.inherited_selection());
        interrupt(&app, temp.path());
        let resumed = app
            .resume(
                app.request().expect("key"),
                row.task,
                paused.control_version,
            )
            .expect("resume inherited choice");
        request_session(&app, row.task);
        resumed
    } else {
        interrupt(&app, temp.path());
        add(&app, 1)
    };
    let task = row.task;
    eventually(|| {
        let reason = app
            .task_view(task)
            .map(crate::status::obstacle)
            .expect("blocker");
        assert!(
            !matches!(
                reason,
                Some(crate::status::Backend | crate::status::ExitProof)
            ),
            "{reason:?}"
        );
        reason == Some(crate::status::Files)
    });
    let held = app.task(task).expect("bound");
    assert_eq!(held.writers().bindings().count(), 1);
    assert!(held.selection().is_some());
    assert_eq!(held.confirmed_selection(), None);
    assert_eq!(held.checkpoint_serial(), None);
    let store = &*app.shared.store;
    let base = store.manifest(store.history(), task).expect("claim");
    assert!(!root.exists());
    if reopen {
        assert_eq!(
            host.shutdown(Duration::from_millis(250)),
            Ok(ShutdownState::TimedOut)
        );
    }
    fs::rename(temp.path().join("elsewhere"), &root).expect("return original root");
    if !reopen {
        eventually(|| {
            let reason = app
                .task_view(task)
                .map(crate::status::obstacle)
                .expect("blocker");
            assert!(
                !matches!(
                    reason,
                    Some(crate::status::Backend | crate::status::ExitProof)
                ),
                "{reason:?}"
            );
            app.task_view(task)
                .map(|view| view.record.completion())
                .expect("completion")
                .is_some_and(|c| c.wanted_complete())
        });
    }
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
    let host = ManagedProfile::open(options).expect("no leaked process registration");
    let app = client(&host);
    let successor = app.task(task).expect("successor");
    if successor.creation() == Creation::Ready
        && successor
            .completion()
            .is_some_and(|sample| sample.wanted_complete())
    {
        request_session(&app, task);
    }
    eventually(|| {
        let verified = app.task(task).expect("rechecked");
        verified.checkpoint_serial().is_some()
            && verified.completion().is_some_and(|c| c.wanted_complete())
    });
    let verified = app.task(task).expect("rechecked");
    assert_ne!(verified.execution(), held.execution());
    assert_eq!(verified.control_version(), row.control_version);
    assert_eq!(verified.desired(), Desired::Run);
    assert_eq!(verified.confirmed_selection(), held.latest_selection());
    assert!(!verified.is_released());
    let store = &*app.shared.store;
    assert!(store.manifest(store.history(), task) == Ok(base));
    app.remove(app.request().expect("key"), task, row.control_version)
        .expect("remove");
    eventually(|| app.task(task).expect("released").is_released());
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
}
