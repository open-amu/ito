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
        let torrent = torrent();
        let key = host_id();
        let create = old.add(key, &torrent, only(2)).expect("create");
        let task_id = create.task;
        if wait {
            eventually(|| running(&old.task_view(task_id).expect("snapshot")));
        }
        close(&first);
        assert_eq!(old.task_view(task_id).err(), Some(ProfileError::Closed));
        for _ in 0..2 {
            let next = ManagedProfile::open(opts.clone()).expect("reopen");
            let current = client(&next);
            assert_eq!(current.add(key, &torrent, only(2)), Ok(create));
            assert_eq!(
                current.select(task_id, Some(create.control_version), &[file(2)]),
                Ok(create.control_version)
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
    let first = app.add(host_id(), &torrent(), only(2)).expect("task");
    let task_id = first.task;
    let task = || app.task_view(task_id).expect("snapshot");
    eventually(|| running(&task()));
    let pause = app
        .pause(task_id, Some(first.control_version))
        .expect("pause");
    eventually(|| {
        let view = task();
        view.record.desired == Desired::Paused && view.status.activity == Activity::Idle
    });
    let changed = app
        .select(task_id, Some(pause), &[file(1)])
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
    app.resume(task_id, Some(changed)).expect("resume");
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
    let key = host_id();
    let value = torrent();
    let denied = app.add(key, &value, only(2));
    assert!(denied.is_err(), "lost lock must reject a new admission");
    assert_eq!(app.add(key, &value, only(2)), denied);
    assert!(!root.path().join("test").exists());
    assert!(profile.shutdown(Duration::from_secs(10)).is_err());
}
