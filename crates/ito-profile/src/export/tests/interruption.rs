//! Use private gates around the actual rename. Killing the child leaves the
//! original writer retired so the test needs no inferred exit proof.

use super::*;
use crate::{Export, ExportStatus};
use std::{
    env,
    process::Command,
    sync::{Arc, mpsc::sync_channel},
    thread,
};

fn gated(
    app: &ProfileClient,
    task: TaskId,
    path: &Path,
    cut: Cut,
    hook: impl FnOnce() + Send + 'static,
) -> Arc<Export> {
    let copy = app
        .export(task, FileId::new(1).expect("file"), path)
        .expect("request");
    *copy.probe.lock().expect("probe") = Some((cut, Box::new(hook)));
    Arc::new(copy)
}

#[test]
fn a_same_length_edit_after_issue_leaves_the_target_unpublished() {
    let (_guard, temp, host, app) = profile();
    let task = full(&app);
    let path = destination(temp.path());
    let folder = path.parent().expect("private destination").to_owned();
    let copy = gated(&app, task, &path, Cut::Issued, move || {
        let mut entries = fs::read_dir(&folder).expect("staging directory");
        let staged = entries.next().expect("prepared").expect("entry").path();
        assert!(entries.next().is_none());
        assert_eq!(
            fs::read(&staged).expect("original bytes"),
            vec![b'A'; 16384]
        );
        fs::write(staged, vec![b'B'; 16384]).expect("same length and object");
    });
    for _ in 0..2 {
        assert_eq!(copy.run(), Ok(ExportStatus::Conflict));
        assert!(!path.exists(), "a changed staging file became visible");
        assert_eq!(
            fs::read(temp.path().join("output/x")).expect("source"),
            vec![b'A'; 16384]
        );
    }
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn cancellation_revocation_and_shutdown_during_the_final_scan_prevent_a_rename() {
    for action in 0..4 {
        let (_guard, temp, host, app) = profile();
        let task = empty(&app);
        let path = destination(temp.path());
        let (held, arrived) = sync_channel(0);
        let (release, wait) = sync_channel(0);
        let copy = gated(&app, task, &path, Cut::Verified, move || {
            held.send(()).expect("verified");
            wait.recv_timeout(TIMEOUT).expect("release");
        });
        let worker = Arc::clone(&copy);
        let handle = thread::spawn(move || worker.run());
        arrived.recv_timeout(TIMEOUT).expect("pre-rename");
        match action {
            0 => copy.cancel(),
            1 => host.revoke(app.scope.principal).expect("revoke"),
            2 => {
                app.pause(task, None).expect("pause");
            }
            _ => assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut)),
        }
        release.send(()).expect("release");
        assert_eq!(
            handle.join().expect("copy"),
            Err(ProfileError::Storage(StoreFailure::OutcomeUnknown))
        );
        assert!(!path.exists());
        assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    }
}

#[test]
fn cancellation_revocation_and_shutdown_fence_the_next_publication() {
    for action in 0..4 {
        let (_guard, temp, host, app) = profile();
        let task = empty(&app);
        let path = destination(temp.path());
        let (held, arrived) = sync_channel(0);
        let (release, wait) = sync_channel(0);
        let copy = gated(&app, task, &path, Cut::Inspected, move || {
            held.send(()).expect("held");
            wait.recv_timeout(TIMEOUT).expect("release");
        });
        let worker = Arc::clone(&copy);
        let handle = thread::spawn(move || worker.run());
        arrived.recv_timeout(TIMEOUT).expect("verified");
        assert_eq!(copy.run(), Err(ProfileError::Storage(StoreFailure::Busy)));
        let expected = match action {
            0 => {
                copy.cancel();
                copy.cancel();
                ProfileError::Cancelled
            }
            1 => {
                host.revoke(app.scope.principal).expect("revoke");
                ProfileError::Storage(StoreFailure::Unauthorized)
            }
            2 => {
                app.pause(task, None).expect("pause");
                ProfileError::Storage(StoreFailure::StalePlan)
            }
            _ => {
                assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
                ProfileError::Closed
            }
        };
        release.send(()).expect("release");
        assert_eq!(handle.join().expect("copy"), Err(expected));
        assert!(!path.exists());
        assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    }
}

#[test]
fn cancellation_after_rename_returns_uncertainty_and_the_same_target_settles_it() {
    let (_guard, temp, host, app) = profile();
    let task = empty(&app);
    let path = destination(temp.path());
    let (held, arrived) = sync_channel(0);
    let (release, wait) = sync_channel(0);
    let copy = gated(&app, task, &path, Cut::Renamed, move || {
        held.send(()).expect("held");
        wait.recv_timeout(TIMEOUT).expect("release");
    });
    let worker = Arc::clone(&copy);
    let handle = thread::spawn(move || worker.run());
    arrived.recv_timeout(TIMEOUT).expect("issued");
    assert!(path.is_file());
    copy.cancel();
    release.send(()).expect("release");
    assert_eq!(
        handle.join().expect("copy"),
        Err(ProfileError::Storage(StoreFailure::OutcomeUnknown))
    );
    let fresh = app.export(task, copy.file, &path).expect("inspect");
    assert_eq!(fresh.run(), Ok(ExportStatus::Published));
    assert_eq!(fresh.run(), Ok(ExportStatus::Published));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

const ROOT: &str = "ITO_EXPORT_TEST_ROOT";
const DESTINATION: &str = "ITO_EXPORT_TEST_DESTINATION";
const NUMBER: &str = "ITO_EXPORT_TEST_TASK";
const CUT: &str = "ITO_EXPORT_TEST_CUT";
const TEST: &str =
    "export::tests::interruption::a_kill_on_either_side_of_rename_never_grants_another_send";

fn child(path: &Path) -> ! {
    let (_host, app) = reopen(path);
    let task =
        TaskId::new(env::var(NUMBER).expect("task").parse().expect("number")).expect("identity");
    let cut = match env::var(CUT).expect("point").as_str() {
        "prepared" => Cut::Prepared,
        "issued" => Cut::Issued,
        "renamed" => Cut::Renamed,
        _ => panic!("invalid point"),
    };
    let destination = env::var_os(DESTINATION).expect("exact spelling");
    let copy = gated(&app, task, Path::new(&destination), cut, || {
        crate::fixture::interruption::hold()
    });
    panic!("missed barrier: {:?}", copy.run());
}

#[test]
fn a_kill_on_either_side_of_rename_never_grants_another_send() {
    if let Some(path) = env::var_os(ROOT) {
        child(Path::new(&path));
    }
    for cut in ["prepared", "issued", "renamed"] {
        let (_guard, temp, host, app) = profile();
        let task = full(&app);
        let file = FileId::new(1).expect("file");
        let path = destination(temp.path());
        assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
        crate::fixture::interruption::kill(
            Command::new(env::current_exe().expect("test"))
                .args(["--exact", TEST, "--nocapture"])
                .env(ROOT, temp.path())
                .env(DESTINATION, &path)
                .env(NUMBER, task.get().to_string())
                .env(CUT, cut),
        );
        assert_eq!(path.exists(), cut == "renamed");
        for _ in 0..2 {
            let (host, app) = reopen(temp.path());
            // An equivalent spelling names the same occupied slot but
            // cannot recover this request or issue a second publication.
            #[cfg(windows)]
            let alias = temp.path().join("exports/copy");
            #[cfg(unix)]
            let alias = temp.path().join("exports//copy");
            assert_ne!(path.as_os_str(), alias.as_os_str());
            assert_eq!(
                app.export(task, file, &alias).expect("alias").run(),
                Err(ProfileError::Storage(StoreFailure::RequestConflict)),
            );
            let copy = app.export(task, file, &path).expect("resume");
            if cut == "issued" {
                assert_eq!(copy.run(), Ok(ExportStatus::Conflict));
                assert!(!path.exists());
            } else {
                assert_eq!(copy.run(), Ok(ExportStatus::Published));
                assert_eq!(fs::read(&path).expect("copy"), vec![b'A'; 16384]);
            }
            assert_eq!(
                fs::read(temp.path().join("output/x")).expect("original"),
                vec![b'A'; 16384]
            );
            assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
        }
    }
}

#[test]
fn a_late_busy_after_issue_is_never_an_admission_refusal() {
    let (_guard, temp, host, app) = profile();
    let task = empty(&app);
    let path = destination(temp.path());
    let copy = gated(&app, task, &path, Cut::Busy, || {});
    assert_eq!(
        copy.run(),
        Err(ProfileError::Storage(StoreFailure::OutcomeUnknown))
    );
    assert_eq!(copy.run(), Ok(ExportStatus::Conflict));
    assert!(!path.exists());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn revocation_fences_a_conflicting_inspection_and_an_unspent_rename() {
    for cut in [Cut::Staged, Cut::Issued] {
        let (_guard, temp, host, app) = profile();
        let task = empty(&app);
        let path = destination(temp.path());
        let (held, arrived) = sync_channel(0);
        let (release, wait) = sync_channel(0);
        let copy = gated(&app, task, &path, cut, move || {
            held.send(()).expect("held");
            wait.recv_timeout(TIMEOUT).expect("release");
        });
        let worker = Arc::clone(&copy);
        let handle = thread::spawn(move || worker.run());
        arrived.recv_timeout(TIMEOUT).expect("at cut");
        host.revoke(app.scope.principal).expect("revoke");
        if cut == Cut::Staged {
            fs::write(&path, b"other").expect("competitor");
        }
        release.send(()).expect("release");
        let result = handle.join().expect("copy");
        if cut == Cut::Staged {
            assert_eq!(
                result,
                Err(ProfileError::Storage(StoreFailure::Unauthorized))
            );
            assert_eq!(fs::read(&path).expect("untouched"), b"other");
        } else {
            assert!(!path.exists());
            assert_eq!(
                result,
                Err(ProfileError::Storage(StoreFailure::OutcomeUnknown))
            );
        }
        assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    }
}

#[test]
fn cancelling_an_unfinished_stream_releases_only_this_private_sibling() {
    let (_guard, temp, host, app) = profile();
    let task = empty(&app);
    let path = destination(temp.path());
    let (held, arrived) = sync_channel(0);
    let (release, wait) = sync_channel(0);
    let copy = gated(&app, task, &path, Cut::Streaming, move || {
        held.send(()).expect("held");
        wait.recv_timeout(TIMEOUT).expect("release");
    });
    let worker = Arc::clone(&copy);
    let handle = thread::spawn(move || worker.run());
    arrived.recv_timeout(TIMEOUT).expect("stream");
    copy.cancel();
    release.send(()).expect("release");
    assert_eq!(handle.join().expect("copy"), Err(ProfileError::Cancelled));
    assert_eq!(
        fs::read_dir(path.parent().expect("exports"))
            .expect("list")
            .count(),
        0
    );
    assert_eq!(
        app.export(task, copy.file, &path).expect("fresh").run(),
        Ok(ExportStatus::Published)
    );
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
