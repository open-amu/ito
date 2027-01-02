//! Missing registrations cannot spend the old owner's clean proof.
//! Restore needs an independent inventory of each original directory.

use super::*;

fn missing_root(result: Result<ManagedProfile, ProfileError>) {
    match result {
        Ok(profile) => {
            let _ = profile.shutdown(WAIT);
            panic!("accepted an omitted or replaced claim");
        }
        Err(error) => assert_eq!(error, ProfileError::Storage(StoreFailure::Unauthorized)),
    }
}

#[test]
fn a_missing_or_replaced_root_preserves_the_original_owner_and_every_claim() {
    let (_sessions, temp, host, app) = create();
    let base = temp.path();
    let torrent = torrent();
    let backup = base.join("db").join("backup.db");
    let one = app
        .add(fixture::host_id(), &torrent, paused(base, "output"))
        .expect("output");
    host.backup(&backup).expect("backup");
    let two = app
        .add(fixture::host_id(), &torrent, paused(base, "second"))
        .expect("after backup");
    let before = [one, two].map(|row| token(&app, row));
    let history = app.scope().history();
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));

    for name in ["output", "second"] {
        missing_root(ManagedProfile::open(single(base, name)));
        missing_root(ManagedProfile::restore(single(base, name), &backup));
    }
    // Move only after all handles are closed. A new directory at the
    // same path cannot replace the second task's registration.
    let original = base.join("second");
    let away = base.join("away");
    fs::rename(&original, &away).expect("move closed directory");
    create_private_directory(&original).expect("vacant replacement");
    let both = options(base, "output", "second");
    missing_root(ManagedProfile::open(both.clone()));
    missing_root(ManagedProfile::restore(both.clone(), &backup));
    assert_eq!(original.read_dir().expect("untouched").count(), 0);
    fs::remove_dir(&original).expect("still empty");
    fs::rename(&away, &original).expect("return original");
    let current = ManagedProfile::open(both).expect("recover both");
    assert!(current.shared.store.previously_clean());
    let app = client(&current);
    assert_eq!(app.scope().history(), history);
    assert_eq!([one, two].map(|row| token(&app, row)), before);
    saved(&app, one, &base.join("output"));
    saved(&app, two, &original);
    assert_eq!(current.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_released_root_can_be_left_out_without_losing_the_receipt_or_its_identity() {
    let (_sessions, temp, host, app) = create();
    let base = temp.path();
    let key = fixture::host_id();
    let torrent = torrent();
    let row = app
        .add(key, &torrent, paused(base, "second"))
        .expect("claim");
    let root = token(&app, row);
    let path = saved(&app, row, &base.join("second"));
    app.remove(row.task, Some(row.control_version))
        .expect("remove");
    fixture::eventually(|| app.task(row.task).expect("task").is_released());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    let current = ManagedProfile::open(single(base, "output")).expect("only unclaimed files");
    let app = client(&current);
    assert_eq!(token(&app, row), root);
    assert!(app.files(row.task).expect("released").is_empty());
    assert_eq!(
        app.add(key, &torrent, AddOptions::default().paused()),
        Err(StoreFailure::RequestConflict.into())
    );
    assert_eq!(current.shutdown(WAIT), Ok(ShutdownState::Clean));
    let original = ManagedProfile::open(options(base, "second", "output")).expect("both");
    assert_eq!(
        client(&original).add(key, &torrent, AddOptions::default().paused()),
        Ok(row)
    );
    assert!(path.is_file());
    assert_eq!(original.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn restore_rechecks_both_roots_before_accepting_a_complete_inventory() {
    let (_sessions, temp, host, app) = create();
    let base = temp.path();
    let torrent = torrent();
    let [one, two] = ["output", "second"].map(|name| {
        app.add(fixture::host_id(), &torrent, paused(base, name))
            .expect("claimed")
    });
    let before = [one, two].map(|row| token(&app, row));
    let backup = base.join("db").join("backup.db");
    host.backup(&backup).expect("backup");
    let later = app
        .add(fixture::host_id(), &torrent, paused(base, "output"))
        .expect("additional");
    let previous = app.scope().history();
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    let host =
        ManagedProfile::restore(options(base, "second", "output"), &backup).expect("restore");
    let app = client(&host);
    let history = app.scope().history();
    assert_eq!(history.profile, previous.profile);
    assert!(history.epoch.get() > previous.epoch.get());
    assert_eq!([one, two].map(|row| token(&app, row)), before);
    // Some temporary volumes cannot attest a previous process. Check
    // the lock's evidence separately from the managed container survey.
    let inventory = host
        .shared
        .lock
        .restore_inventory(history)
        .expect("independent evidence");
    let review = host.restore_review().expect("review");
    assert_eq!(review.is_some(), inventory.is_some());
    if let Some(review) = review {
        assert_eq!(review.previous, previous);
        assert_eq!(review.tasks, [one.task, two.task]);
        assert_eq!(review.additional, [later.task]);
        for name in ["output", "second"] {
            let foreign = base.join(name).join(".ito").join("unexplained");
            fs::create_dir(&foreign).expect("unexpected entry");
            assert_eq!(host.verify_restore(&review), Ok(false));
            assert_eq!(host.restore_review(), Ok(None));
            fs::remove_dir(&foreign).expect("remove only test entry");
            assert_eq!(host.restore_review(), Ok(Some(review.clone())));
        }
        assert_eq!(host.verify_restore(&review), Ok(true));
        assert_eq!(host.verify_restore(&review), Ok(false));
        saved(&app, one, &base.join("output"));
        saved(&app, two, &base.join("second"));
    } else {
        for row in [one, two] {
            fixture::eventually(|| {
                app.task_view(row.task).map(crate::status::obstacle)
                    == Ok(Some(crate::status::Restore))
            });
        }
    }
    assert!(base.join("output").join("x(1)").join("b").is_file());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}
