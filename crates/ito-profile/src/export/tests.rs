//! A published copy must be independent of the original and its evidence
//! must survive a clean reopen without granting a second rename.

mod interruption;

use crate::{
    Completion, FileId, ManagedProfile, PrincipalId, ProfileClient, ProfileError, ProfileOptions,
    ShutdownState, StoreFailure, TaskId,
    fixture::{add, eventually, offline_profile as profile, offline_v2},
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(45);

fn empty(app: &ProfileClient) -> TaskId {
    let task = add(app, 1).task;
    eventually(|| app.task(task).expect("task").completion() == Some(Completion::WantedOnly));
    task
}

fn destination(path: &Path) -> PathBuf {
    let folder = path.join("exports");
    crate::create_private_directory(&folder).expect("private directory");
    folder.join("copy")
}

fn reopen(path: &Path) -> (ManagedProfile, ProfileClient) {
    let host = ManagedProfile::open(offline_v2(ProfileOptions::new(
        path.join("db/tasks.db"),
        path.join("output"),
    )))
    .expect("open");
    let client = host
        .client(PrincipalId::new(1).expect("principal"))
        .expect("client");
    (host, client)
}

#[test]
fn an_empty_copy_needs_an_independent_identity_even_after_restart() {
    let (_guard, temp, host, app) = profile();
    let task = empty(&app);
    let file = FileId::new(1).expect("empty file");
    let path = destination(temp.path());
    let copy = app.export(task, file, &path).expect("request");
    assert_eq!(copy.run(), Ok(crate::ExportStatus::Published));
    assert_eq!(copy.run(), Ok(crate::ExportStatus::Published));
    assert_eq!(fs::read(&path).expect("created"), b"");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(copy.run(), Err(ProfileError::Closed));
    let (host, app) = reopen(temp.path());
    let copy = app.export(task, file, &path).expect("request after reopen");
    assert_eq!(copy.run(), Ok(crate::ExportStatus::Published));
    fs::rename(&path, path.with_extension("away")).expect("move");
    fs::write(&path, []).expect("foreign identical file");
    assert_eq!(copy.run(), Ok(crate::ExportStatus::Conflict));
    fs::remove_file(&path).expect("remove fixture");
    assert_eq!(copy.run(), Ok(crate::ExportStatus::Conflict));
    assert!(!path.exists());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn an_existing_destination_never_grants_a_copy_or_changes_the_original() {
    let (_guard, temp, host, app) = profile();
    let task = empty(&app);
    let file = FileId::new(1).expect("empty");
    let path = destination(temp.path());
    fs::write(&path, b"theirs").expect("occupied");
    let copy = app.export(task, file, &path).expect("request");
    assert_eq!(
        copy.run(),
        Err(ProfileError::Storage(StoreFailure::RequestConflict))
    );
    assert_eq!(fs::read(&path).expect("untouched"), b"theirs");
    assert!(app.files(task).expect("original")[0].saved_path.is_some());
    copy.cancel();
    copy.cancel();
    assert_eq!(copy.run(), Err(ProfileError::Cancelled));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Cut {
    Streaming,
    Staged,
    Prepared,
    Busy,
    Inspected,
    Issued,
    Verified,
    Renamed,
}
pub(super) type Probe = (Cut, Box<dyn FnOnce() + Send>);

pub(super) fn after_commit(request: &super::Export, target: &ito_fs::ExportTarget) {
    use ito_ports::export::{ExportPhase, ExportStore};
    if request
        .probe
        .lock()
        .expect("probe")
        .as_ref()
        .is_some_and(|(point, _)| matches!(point, Cut::Prepared | Cut::Issued))
        && let Some(record) = request
            .client
            .shared
            .store
            .export_record(request.client.scope, request.task, target.destination())
            .expect("observe")
    {
        match record.phase {
            ExportPhase::Prepared => request.reach(Cut::Prepared),
            ExportPhase::Publishing => request.reach(Cut::Issued),
            ExportPhase::Published => {}
        }
    }
}

fn full(app: &ProfileClient) -> TaskId {
    use crate::fixture::{SINGLE, host_id};
    let task = app
        .add(
            host_id(),
            &crate::Torrent::parse(SINGLE).expect("one file"),
            crate::AddOptions::default(),
        )
        .expect("task")
        .task;
    eventually(|| {
        let current = app.task(task).expect("writer");
        current.checkpoint_serial().is_some()
            && !current.rechecking()
            && current
                .writers()
                .bindings()
                .any(|b| current.writers().binding_paused(b) == Some(false))
    });
    crate::playback::tests::driver(app, task)
        .submit_piece(&app.task(task).expect("active"), 0, vec![b'A'; 16384])
        .expect("piece");
    eventually(|| app.task(task).expect("complete").completion() == Some(Completion::AllVerified));
    task
}

#[test]
fn writer_and_retired_copies_keep_the_source_separate_and_reject_byte_changes() {
    let (_guard, temp, host, app) = profile();
    let task = full(&app);
    let file = FileId::new(1).expect("file");
    let path = destination(temp.path());
    let original = app.files(task).expect("file")[0]
        .saved_path
        .clone()
        .expect("original");
    assert_eq!(
        app.export(task, file, &path).expect("live").run(),
        Ok(crate::ExportStatus::Published)
    );
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(temp.path());
    let before = app.task(task).expect("parked");
    assert!(before.direct_playback().is_some());
    let copy = app
        .export(task, file, &path.with_extension("copy"))
        .expect("direct");
    assert_eq!(copy.run(), Ok(crate::ExportStatus::Published));
    for name in [&path, &path.with_extension("copy")] {
        assert_eq!(fs::read(name).expect("result"), vec![b'A'; 16384]);
        fs::write(name, vec![b'B'; 16384]).expect("same length");
        assert_eq!(
            app.export(task, file, name).expect("inspect").run(),
            Ok(crate::ExportStatus::Conflict)
        );
    }
    assert_eq!(app.task(task), Ok(before));
    assert_eq!(fs::read(original).expect("source"), vec![b'A'; 16384]);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[cfg(unix)]
#[test]
fn a_busy_destination_returns_the_copy_slot_before_waiting() {
    let (_guard, temp, host, app) = profile();
    let task = empty(&app);
    let file = FileId::new(1).expect("empty file");
    let path = destination(temp.path());
    let copy = app.export(task, file, &path).expect("request");
    let directory = fs::File::open(path.parent().expect("parent")).expect("open");
    directory.try_lock().expect("exclude publication");
    let next = app.clone();
    *app.shared.before_retry.lock().expect("gate") = Some(Box::new(move || {
        drop(directory);
        let slot = ito_runtime::Export::new(
            &*next.shared.store,
            next.scope,
            task,
            file,
            &next.shared.scheduler,
        );
        assert!(slot.is_ok(), "refused target retained the only copy slot");
    }));
    assert_eq!(copy.run(), Ok(crate::ExportStatus::Published));
    assert!(app.shared.before_retry.lock().expect("gate").is_none());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
