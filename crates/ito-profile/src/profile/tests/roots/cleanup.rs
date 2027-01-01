//! A released root can be left out of a later open. A pending cleanup
//! waits for its return while an earlier publication remains inspectable.

use super::*;
use crate::{
    DeletionKey, DeletionPhase, ExportStatus,
    playback::tests::{driver, running},
};

#[test]
fn identical_names_keep_their_reviewed_directories_after_swapping_the_default() {
    let (_sessions, temp, host, app) = create();
    let base = temp.path();
    let [first, second] = ["output", "second"].map(|name| {
        app.add(fixture::host_id(), &torrent(), paused(base, name))
            .expect("paused")
    });
    let original = saved(&app, first, &base.join("output"));
    let sibling = saved(&app, second, &base.join("second"));
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    let host = ManagedProfile::open(options(base, "second", "output")).expect("reversed");
    let app = client(&host);
    let [left, right] = [first, second].map(|row| app.deletion_review(row.task).expect("review"));
    assert!(left.files().eq(right.files()));
    assert_eq!(left.output(), base.join("output"));
    assert_eq!(right.output(), base.join("second"));
    host.delete(&left).expect("only the first");
    fixture::eventually(|| {
        app.deletion_status(first.task)
            .expect("cleanup")
            .contains(&(
                DeletionKey::Payload(FileId::new(2).expect("file")),
                DeletionPhase::Removed,
            ))
    });
    assert!(!original.exists());
    assert!(sibling.is_file());
    assert!(
        app.deletion_status(second.task)
            .expect("no removal")
            .is_empty()
    );
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn an_omitted_root_delays_only_its_own_cleanup_until_the_next_open() {
    let (_sessions, temp, host, app) = create();
    let base = temp.path();
    let [first, second] = ["second", "output"].map(|name| {
        app.add(fixture::host_id(), &torrent(), paused(base, name))
            .expect("paused")
    });
    let original = saved(&app, first, &base.join("second"));
    let sibling = saved(&app, second, &base.join("output"));
    let held = fs::File::open(&original).expect("outside reader");
    held.try_lock_shared().expect("delay cleanup");
    let payload = DeletionKey::Payload(FileId::new(2).expect("second"));
    let pending = |app: &ProfileClient| {
        let status = app.deletion_status(first.task).expect("original cleanup");
        status.contains(&(payload, DeletionPhase::Pending))
            && status.contains(&(DeletionKey::Internal(1), DeletionPhase::Removed))
    };
    host.delete(&app.deletion_review(first.task).expect("first list"))
        .expect("confirmed");
    fixture::eventually(|| pending(&app));
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    drop(held);

    let host = ManagedProfile::open(single(base, "output")).expect("only the second claim");
    let app = client(&host);
    assert!(app.files(first.task).expect("released").is_empty());
    assert!(sibling.exists());
    host.delete(&app.deletion_review(second.task).expect("second list"))
        .expect("confirmed");
    fixture::eventually(|| {
        app.deletion_status(second.task)
            .expect("sibling cleanup")
            .contains(&(payload, DeletionPhase::Removed))
    });
    assert!(!sibling.exists());
    assert!(pending(&app));
    assert!(original.exists());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));

    let host = ManagedProfile::open(options(base, "output", "second")).expect("both roots");
    let app = client(&host);
    fixture::eventually(|| {
        app.deletion_status(first.task)
            .expect("original cleanup")
            .contains(&(payload, DeletionPhase::Removed))
    });
    assert!(!original.exists());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn direct_export_uses_the_original_root_but_inspection_survives_its_release() {
    let (_sessions, temp, host, app) = create();
    let base = temp.path();
    let file = FileId::new(1).expect("payload");
    let task = app
        .add(
            fixture::host_id(),
            &Torrent::parse(fixture::SINGLE).expect("single v2 piece"),
            AddOptions::default().output(base.join("second")),
        )
        .expect("second root")
        .task;
    fixture::eventually(|| running(&app, task));
    let piece = vec![b'A'; 16_384];
    driver(&app, task)
        .submit_piece(&app.task(task).expect("running"), 0, piece.clone())
        .expect("offline piece");
    fixture::eventually(|| {
        app.task(task).expect("live").completion() == Some(crate::Completion::AllVerified)
    });
    fixture::saved_path(&app, task, file, base.join("second").join("x"));
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    let host = ManagedProfile::open(options(base, "output", "second")).expect("both roots");
    let app = client(&host);
    assert!(app.task(task).expect("parked").direct_playback().is_some());
    let directory = base.join("exports");
    create_private_directory(&directory).expect("private destination");
    let path = directory.join("copy");
    let export = app.export(task, file, &path).expect("request");
    assert_eq!(export.run(), Ok(ExportStatus::Published));
    assert_eq!(fs::read(&path).expect("exported contents"), piece);
    app.remove(task, None).expect("release source");
    fixture::eventually(|| app.task(task).expect("task").is_released());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    let host = ManagedProfile::open(single(base, "output")).expect("source root omitted");
    let app = client(&host);
    let export = app.export(task, file, &path).expect("lookup");
    assert_eq!(export.run(), Ok(ExportStatus::Published));
    fs::remove_file(&path).expect("remove published copy");
    assert_eq!(export.run(), Ok(ExportStatus::Conflict));
    assert!(!path.exists());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}
