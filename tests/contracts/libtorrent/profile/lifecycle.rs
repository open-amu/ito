//! A clean close returns all custody, even while stale client handles live.

use super::*;
use ito_profile::{ProfileError, TaskBlocker};

fn options(db: &ManagedDir, root: &ManagedDir) -> ProfileOptions {
    ProfileOptions::new(db.path().join("profile.db"), root.path())
}

fn close(profile: &mut ManagedProfile) {
    assert_eq!(
        profile.close(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(profile.close(Duration::ZERO), Ok(ShutdownState::Clean));
}

#[test]
fn shutdown_before_or_after_first_confirmation_keeps_the_same_receipts_and_intent() {
    for wait in [false, true] {
        let db = ManagedDir::new().expect("database");
        let root = ManagedDir::new().expect("root");
        let opts = options(&db, &root);
        let mut first = ManagedProfile::create(opts.clone()).expect("create");
        let old = client(&first);
        let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
        let add = request(&old);
        let create = old.create(add, &info, &sources).expect("create");
        let key = request(&old);
        let task_id = create.task;
        let selected = old
            .select(key, task_id, create.control_version, &[file(2)])
            .expect("select");
        if wait {
            eventually(|| {
                old.task(task_id)
                    .expect("snapshot")
                    .checkpoint_serial()
                    .is_some()
            });
        }
        close(&mut first);
        assert_eq!(old.task(task_id), Err(ProfileError::Closed));
        for _ in 0..2 {
            let mut next = ManagedProfile::open(opts.clone()).expect("reopen");
            let current = client(&next);
            assert_eq!(current.receipt(add), Ok(Some(create)));
            assert_eq!(
                current.select(key, task_id, create.control_version, &[file(2)]),
                Ok(selected)
            );
            eventually(|| {
                current
                    .task(task_id)
                    .expect("task")
                    .checkpoint_serial()
                    .is_some()
            });
            let task = current.task(task_id).expect("checked");
            assert_eq!(task.desired(), Desired::Run);
            assert!(task.confirmed_selection().is_some());
            assert_eq!(
                current.blocker(task_id),
                Ok(Some(TaskBlocker::NetworkConfirmation))
            );
            close(&mut next);
        }
    }
}

#[test]
fn failure_to_register_the_root_does_not_permanently_lock_a_new_profile() {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let wrong = ProfileOptions::new(db.path().join("profile.db"), root.path().join("missing"));
    assert!(ManagedProfile::create(wrong).is_err());
    let mut profile = ManagedProfile::open(options(&db, &root)).expect("retry open");
    close(&mut profile);
}

#[test]
fn a_paused_reselection_is_delivered_without_a_resume_and_survives_close() {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let opts = options(&db, &root);
    let mut profile = ManagedProfile::create(opts.clone()).expect("profile");
    let app = client(&profile);
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let first = app.create(request(&app), &info, &sources).expect("task");
    let task_id = first.task;
    let task = || app.task(task_id).expect("snapshot");
    let selected = app
        .select(request(&app), task_id, first.control_version, &[file(2)])
        .expect("choose");
    eventually(|| task().checkpoint_serial().is_some());
    let binding = task().writers().bindings().next().expect("writer");
    let pause = app
        .pause(request(&app), task_id, selected.control_version)
        .expect("pause");
    eventually(|| task().writers().binding_paused(binding) == Some(true));
    let changed = app
        .select(request(&app), task_id, pause.control_version, &[file(1)])
        .expect("change");
    eventually(|| task().confirmed_selection() == task().latest_selection());
    assert_eq!(task().desired(), Desired::Paused);
    close(&mut profile);
    let mut reopened = ManagedProfile::open(opts).expect("open again");
    let app = client(&reopened);
    assert_eq!(app.task(task_id).expect("task").desired(), Desired::Paused);
    app.resume(request(&app), task_id, changed.control_version)
        .expect("resume");
    eventually(|| {
        app.task(task_id)
            .expect("checked")
            .checkpoint_serial()
            .is_some()
    });
    close(&mut reopened);
}

#[test]
fn losing_the_process_lock_stops_every_client_and_cannot_certify_shutdown() {
    if !ito_sqlite::ProcessLock::is_supported() {
        return;
    }
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let mut profile = ManagedProfile::create(options(&db, &root)).expect("create");
    let app = client(&profile);
    std::fs::write(db.path().join("profile.db.ito-life"), b"invalid").expect("damage local record");
    let key = app.request();
    assert!(key.is_err(), "lost lock must reject a new request window");
    assert_eq!(app.request(), key);
    assert!(profile.close(Duration::from_secs(10)).is_err());
}
