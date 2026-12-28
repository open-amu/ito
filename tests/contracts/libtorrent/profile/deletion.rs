//! Losing a file cannot supply a checkpoint or strand a writer. Removal
//! still has to wait for that writer and the independent directory drain.

#[cfg(unix)]
#[path = "deletion/changed.rs"]
mod changed;
#[cfg(unix)]
#[path = "deletion/folder.rs"]
mod folder;

use super::*;
use ito_profile::TaskBlocker;
use std::{fs, path::PathBuf};

fn selected(profile: &ManagedProfile, root: &ManagedDir) -> (Task, PathBuf) {
    let app = client(profile);
    let (info, sources) = Metainfo::extract(&pieces::metadata()).expect("torrent");
    let first = app.create(request(&app), &info, &sources).expect("task");
    app.select(request(&app), first.task, first.control_version, &[file(2)])
        .expect("selection");
    let snapshot = || app.task(first.task).expect("task");
    eventually(|| snapshot().checkpoint_serial().is_some());
    let path = fs::read_dir(root.path())
        .expect("groups")
        .map(|entry| entry.expect("group").path())
        .filter(|path| path.is_dir())
        .flat_map(|path| fs::read_dir(path).expect("members"))
        .map(|entry| entry.expect("member").path())
        .find(|path| {
            path.file_name()
                .expect("name")
                .to_string_lossy()
                .starts_with("payload-")
        })
        .expect("selected payload");
    (snapshot(), path)
}

fn close(profile: &mut ManagedProfile) {
    assert_eq!(
        profile.close(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}

fn remove(profile: &mut ManagedProfile, task: &Task) {
    let app = client(profile);
    let task_id = task.execution().task;
    let accepted = app
        .remove(request(&app), task_id, task.control_version())
        .expect("remove");
    eventually(|| app.task(task_id).expect("task").is_released());
    let released = app.task(task_id).expect("released");
    assert_eq!(released.control_version(), accepted.control_version);
    assert_eq!(released.desired(), Desired::Removed);
    assert_eq!(app.blocker(task_id), Ok(None));
    close(profile);
}

fn reopen(options: ProfileOptions, before: &Task) {
    let mut profile = ManagedProfile::open(options).expect("reopen");
    let app = client(&profile);
    let task_id = before.execution().task;
    eventually(|| {
        let reason = app.blocker(task_id).expect("blocker");
        assert!(
            !matches!(reason, Some(TaskBlocker::Backend | TaskBlocker::ExitProof)),
            "{reason:?}"
        );
        reason == Some(TaskBlocker::Files)
    });
    let task = app.task(task_id).expect("refused");
    assert_eq!(task.control_version(), before.control_version());
    assert_eq!(task.desired(), Desired::Run);
    assert_eq!(task.selection(), None);
    assert!(task.latest_selection().is_some());
    assert!(task.checkpoint_serial().is_none());
    assert_ne!(task.execution(), before.execution());
    assert!(matches!(task.creation(), Creation::Bound(..)));
    assert!(!task.is_released());
    remove(&mut profile, &task);
}

#[test]
fn deletion_after_close_refuses_the_unsent_selection_and_keeps_removal_available() {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let mut profile = ManagedProfile::create(options.clone()).expect("create");
    let (task, path) = selected(&profile, &root);
    close(&mut profile);
    fs::remove_file(&path).expect("delete while closed");
    reopen(options, &task);
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn deletion_before_removal_still_releases_the_stopped_writer() {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let mut profile = ManagedProfile::create(options).expect("create");
    let (task, path) = selected(&profile, &root);
    fs::remove_file(&path).expect("unlink open payload");
    remove(&mut profile, &task);
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn deletion_before_close_retires_without_a_false_checkpoint_and_preserves_intent() {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let mut profile = ManagedProfile::create(options.clone()).expect("create");
    let (task, path) = selected(&profile, &root);
    fs::remove_file(&path).expect("unlink open payload");
    close(&mut profile);
    reopen(options, &task);
    assert!(!path.exists());
}

#[test]
fn closing_after_a_refused_choice_keeps_the_claim_until_the_next_removal() {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let mut profile = ManagedProfile::create(options.clone()).expect("create");
    let (task, path) = selected(&profile, &root);
    let task_id = task.execution().task;
    close(&mut profile);
    fs::remove_file(&path).expect("delete after close");
    let mut refused = ManagedProfile::open(options.clone()).expect("reopen");
    let app = client(&refused);
    eventually(|| app.blocker(task_id) == Ok(Some(TaskBlocker::Files)));
    close(&mut refused);
    let mut ready = ManagedProfile::open(options).expect("open without the original choice");
    let app = client(&ready);
    let next = app.task(task_id).expect("retained");
    assert!(!next.is_released());
    assert_eq!(next.creation(), Creation::Ready);
    assert_eq!(next.control_version(), task.control_version());
    assert_eq!(next.selection(), None);
    assert_eq!(app.blocker(task_id), Ok(Some(TaskBlocker::Selection)));
    remove(&mut ready, &next);
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn deletion_before_pause_keeps_the_writer_available_for_removal() {
    let db = ManagedDir::new().expect("db");
    let root = ManagedDir::new().expect("root");
    let options = ProfileOptions::new(db.path().join("tasks.db"), root.path());
    let mut profile = ManagedProfile::create(options).expect("create");
    let (task, path) = selected(&profile, &root);
    let task_id = task.execution().task;
    let app = client(&profile);
    fs::remove_file(&path).expect("unlink open file");
    app.pause(request(&app), task_id, task.control_version())
        .expect("pause");
    eventually(|| {
        let reason = app.blocker(task_id).expect("reason");
        assert!(
            !matches!(reason, Some(TaskBlocker::Backend | TaskBlocker::ExitProof)),
            "{reason:?}"
        );
        reason == Some(TaskBlocker::Files)
    });
    let paused = app.task(task_id).expect("retained");
    assert_eq!(paused.execution(), task.execution());
    assert_eq!(paused.checkpoint_serial(), task.checkpoint_serial());
    assert_eq!(paused.desired(), Desired::Paused);
    assert!(!paused.is_released());
    remove(&mut profile, &paused);
}
