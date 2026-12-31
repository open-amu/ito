//! Losing a file cannot supply a checkpoint or strand a writer. Removal
//! still has to wait for that writer and the independent directory drain.

#[cfg(unix)]
#[path = "deletion/changed.rs"]
mod changed;
#[cfg(unix)]
#[path = "deletion/folder.rs"]
mod folder;

use super::*;
use ito_profile::TaskId;
use std::{fs, path::PathBuf};

// A failed flush must preserve the exact seal, even when a second
// checkpoint would describe the same incomplete file.
fn checkpoint(db: &ManagedDir, task: TaskId) -> (u64, Option<u64>) {
    rusqlite::Connection::open_with_flags(db.path().join("tasks.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("observer").query_row(
            "SELECT execution_id,checkpoint_serial FROM tasks JOIN executions USING(task_id) WHERE task_id=?1 AND active=1",
            [task.get()], |row| Ok((row.get(0)?, row.get(1)?))
        ).expect("current execution")
}

#[cfg(unix)]
fn internal(db: &ManagedDir, root: &ManagedDir, execution: u64) -> PathBuf {
    let name: String = rusqlite::Connection::open_with_flags(
        db.path().join("tasks.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .expect("observer")
    .query_row(
        "SELECT lower(hex(container_token)) FROM file_manifests WHERE execution_id=?1",
        [execution],
        |row| row.get(0),
    )
    .expect("original base");
    let base = root.path().join(".ito").join(name);
    assert!(base.join("edge").is_file());
    assert!(base.join("checkpoint").is_file());
    base
}

fn selected(profile: &ManagedProfile, root: &ManagedDir) -> (Projection, PathBuf) {
    let app = client(profile);
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let first = app.create(request(&app), &info, &sources).expect("task");
    app.select(request(&app), first.task, first.control_version, &[file(2)])
        .expect("selection");
    let snapshot = || app.task_view(first.task).expect("task");
    eventually(|| running(&snapshot()));
    let files = app.files(first.task).expect("files");
    let saved = files
        .iter()
        .find(|entry| entry.file_id == file(2))
        .expect("selected payload");
    assert!(saved.selected && !saved.missing);
    let path = root.path().join("test/b");
    assert_eq!(saved.saved_path.as_ref(), Some(&path));
    assert!(path.is_file());
    (snapshot().record, path)
}

fn close(profile: &ManagedProfile) {
    assert_eq!(
        profile.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}

fn remove(profile: &ManagedProfile, task: &Projection) {
    let app = client(profile);
    let task_id = task.task;
    let accepted = app
        .remove(request(&app), task_id, task.control_version)
        .expect("remove");
    let released = crate::wait(|| {
        let view = app.task_view(task_id).expect("release");
        view.record.released.then_some(view)
    });
    assert_eq!(released.record.control_version, accepted.control_version);
    assert_eq!(released.record.desired, Desired::Removed);
    assert_eq!(released.status.activity, Activity::Idle);
    close(profile);
}

fn reopen(db: &ManagedDir, options: ProfileOptions, before: &Projection, original: u64) {
    let profile = ManagedProfile::open(options).expect("reopen");
    let app = client(&profile);
    let task_id = before.task;
    eventually(|| {
        let reason = app.task_view(task_id).expect("blocker").status.activity;
        assert!(
            !matches!(
                reason,
                Activity::Blocked(TaskBlocker::Backend | TaskBlocker::ExitProof)
            ),
            "{reason:?}"
        );
        reason == Activity::Blocked(TaskBlocker::Files)
    });
    let task = app.task_view(task_id).expect("refused").record;
    assert_eq!(task.control_version, before.control_version);
    assert_eq!(task.desired, Desired::Run);
    assert_eq!(task.selection, None);
    assert!(task.latest_selection.is_some());
    assert_eq!(task.completion(), None);
    let (successor, serial) = checkpoint(db, task_id);
    assert_ne!(successor, original);
    assert_eq!(serial, None);
    assert!(matches!(task.creation, CreationStage::Bound));
    assert!(!task.released);
    remove(&profile, &task);
}

#[test]
fn deletion_after_close_refuses_the_unsent_selection_and_keeps_removal_available() {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options.clone()).expect("create");
    let (task, path) = selected(&profile, &root);
    let original = checkpoint(&db, task.task).0;
    close(&profile);
    fs::remove_file(&path).expect("delete while closed");
    reopen(&db, options, &task, original);
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn deletion_before_removal_still_releases_the_stopped_writer() {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options).expect("create");
    let (task, path) = selected(&profile, &root);
    fs::remove_file(&path).expect("unlink open payload");
    remove(&profile, &task);
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn deletion_before_close_retires_without_a_false_checkpoint_and_preserves_intent() {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options.clone()).expect("create");
    let (task, path) = selected(&profile, &root);
    let original = checkpoint(&db, task.task).0;
    fs::remove_file(&path).expect("unlink open payload");
    close(&profile);
    reopen(&db, options, &task, original);
    assert!(!path.exists());
}

#[test]
fn closing_after_a_refused_choice_keeps_the_claim_until_the_next_removal() {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options.clone()).expect("create");
    let (task, path) = selected(&profile, &root);
    let task_id = task.task;
    close(&profile);
    fs::remove_file(&path).expect("delete after close");
    let refused = ManagedProfile::open(options.clone()).expect("reopen");
    let app = client(&refused);
    eventually(|| {
        app.task_view(task_id).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::Files)
    });
    close(&refused);
    let ready = ManagedProfile::open(options).expect("open with no effective choice");
    let app = client(&ready);
    let next = app.task_view(task_id).expect("retained").record;
    assert!(!next.released);
    assert_eq!(next.creation, CreationStage::Ready);
    assert_eq!(next.control_version, task.control_version);
    assert_eq!(next.selection, None);
    // A fresh scan must distinguish a displaced default from a task
    // that never had a choice. No create or new request can be consumed.
    eventually(|| {
        app.task_view(task_id).expect("status").status.activity
            == Activity::Blocked(TaskBlocker::Files)
    });
    assert_eq!(app.task_view(task_id).expect("no dispatch").record, next);
    let files = app.files(task_id).expect("choice retained");
    assert!(files[1].selected && files[1].missing);
    assert_eq!(files[1].saved_path, None);
    remove(&ready, &next);
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn deletion_before_pause_keeps_the_writer_available_for_removal() {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let profile = ManagedProfile::create(options).expect("create");
    let (task, path) = selected(&profile, &root);
    let task_id = task.task;
    let app = client(&profile);
    let original = checkpoint(&db, task_id);
    fs::remove_file(&path).expect("unlink open file");
    app.pause(request(&app), task_id, task.control_version)
        .expect("pause");
    eventually(|| {
        let reason = app.task_view(task_id).expect("reason").status.activity;
        assert!(
            !matches!(
                reason,
                Activity::Blocked(TaskBlocker::Backend | TaskBlocker::ExitProof)
            ),
            "{reason:?}"
        );
        reason == Activity::Blocked(TaskBlocker::Files)
    });
    let paused = app.task_view(task_id).expect("retained").record;
    assert_eq!(checkpoint(&db, task_id), original);
    assert_eq!(paused.completion(), task.completion());
    assert_eq!(paused.desired, Desired::Paused);
    assert!(!paused.released);
    remove(&profile, &paused);
}
