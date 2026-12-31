//! A clean close returns all custody, even while stale client handles live.

use super::*;
use ito_profile::ProfileError;

fn options(db: &ManagedDir, root: &ManagedDir) -> ProfileOptions {
    ProfileOptions::new(db.path().join("profile.db"), root.path())
}

fn close(profile: &ManagedProfile) {
    assert_eq!(
        profile.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
    assert_eq!(profile.shutdown(Duration::ZERO), Ok(ShutdownState::Clean));
}

#[test]
fn shutdown_before_or_after_first_confirmation_keeps_the_same_receipts_and_intent() {
    for wait in [false, true] {
        let db = ManagedDir::new().expect("database");
        let root = ManagedDir::new().expect("root");
        let opts = options(&db, &root);
        let first = ManagedProfile::create(opts.clone()).expect("create");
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
            eventually(|| running(&old.task_view(task_id).expect("snapshot")));
        }
        close(&first);
        assert_eq!(old.task_view(task_id).err(), Some(ProfileError::Closed));
        for _ in 0..2 {
            let next = ManagedProfile::open(opts.clone()).expect("reopen");
            let current = client(&next);
            assert_eq!(current.receipt(add), Ok(Some(create)));
            assert_eq!(
                current.select(key, task_id, create.control_version, &[file(2)]),
                Ok(selected)
            );
            eventually(|| {
                let view = current.task_view(task_id).expect("checked");
                running(&view)
                    && view.status.activity == Activity::Blocked(TaskBlocker::NetworkConfirmation)
            });
            close(&next);
        }
    }
}

#[test]
fn failure_to_register_the_root_does_not_permanently_lock_a_new_profile() {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let missing = root.path().join("missing");
    let wrong = ProfileOptions::new(db.path().join("profile.db"), missing.join("Ito"));
    assert!(ManagedProfile::create(wrong).is_err());
    assert!(!missing.try_exists().expect("no parent created"));
    let profile = ManagedProfile::open(options(&db, &root)).expect("retry open");
    close(&profile);
}

#[test]
fn a_paused_reselection_is_delivered_without_a_resume_and_survives_close() {
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let opts = options(&db, &root);
    let profile = ManagedProfile::create(opts.clone()).expect("profile");
    let app = client(&profile);
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let first = app.create(request(&app), &info, &sources).expect("task");
    let task_id = first.task;
    let task = || app.task_view(task_id).expect("snapshot");
    let selected = app
        .select(request(&app), task_id, first.control_version, &[file(2)])
        .expect("choose");
    eventually(|| running(&task()));
    let pause = app
        .pause(request(&app), task_id, selected.control_version)
        .expect("pause");
    eventually(|| {
        let view = task();
        view.record.desired == Desired::Paused && view.status.activity == Activity::Idle
    });
    let changed = app
        .select(request(&app), task_id, pause.control_version, &[file(1)])
        .expect("change");
    eventually(|| {
        let record = task().record;
        matches!(record.selection, Some(SelectionStatus::Confirmed(key)) if Some(key) == record.latest_selection)
    });
    assert_eq!(task().record.desired, Desired::Paused);
    close(&profile);
    let reopened = ManagedProfile::open(opts).expect("open again");
    let app = client(&reopened);
    assert_eq!(
        app.task_view(task_id).expect("task").record.desired,
        Desired::Paused
    );
    app.resume(request(&app), task_id, changed.control_version)
        .expect("resume");
    eventually(|| running(&app.task_view(task_id).expect("checked")));
    close(&reopened);
}

#[test]
fn losing_the_process_lock_stops_every_client_and_cannot_certify_shutdown() {
    if !ito_sqlite::ProcessLock::is_supported() {
        return;
    }
    let db = ManagedDir::new().expect("database");
    let root = ManagedDir::new().expect("root");
    let profile = ManagedProfile::create(options(&db, &root)).expect("create");
    let app = client(&profile);
    let life = db.path().join("profile.db.ito-life");
    #[cfg(unix)]
    std::fs::write(life, b"invalid").expect("damage local record");
    #[cfg(windows)]
    {
        // Byte locking rejects the write even after CreateFile truncates.
        // Damage only the length, then verify that the record is gone.
        let record = std::fs::File::options()
            .write(true)
            .open(life)
            .expect("sidecar");
        assert!(record.metadata().expect("active record").len() > 0);
        record.set_len(0).expect("truncate local record");
        assert_eq!(record.metadata().expect("lost record").len(), 0);
    }
    let key = app.request();
    assert!(key.is_err(), "lost lock must reject a new request window");
    assert_eq!(app.request(), key);
    assert!(profile.shutdown(Duration::from_secs(10)).is_err());
}
