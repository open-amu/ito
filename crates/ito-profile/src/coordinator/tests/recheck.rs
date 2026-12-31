//! A voluntary check must survive handoff without resuming a paused task,
//! bypassing the first seal or forgetting the user's selected files.

use super::*;
use crate::{
    AddOptions, Torrent,
    fixture::{host_id, next_window, receipt},
};
use ito_domain::Completion;

#[test]
fn a_running_download_checks_its_files_on_a_new_picker_and_resumes() {
    let (_sessions, _temp, host, app) = profile();
    let row = add(&app, 2);
    let task = row.task;
    eventually(|| app.task(task).expect("first").completion() == Some(Completion::Incomplete));
    let first = app.task(task).expect("writer");
    let window = next_window(&app);
    let accepted = app.recheck(task).expect("check without manual pause");
    assert_eq!(accepted.get(), first.control_version().get() + 1);
    assert_eq!(
        receipt(&app, window).expect("receipt").control_version,
        accepted
    );
    eventually(|| {
        let next = app.task(task).expect("second");
        next.execution() != first.execution()
            && next.completion() == Some(Completion::Incomplete)
            && next.checkpoint_serial().is_some()
            && !next.writers().all_paused()
    });
    let checked = app.task(task).expect("sealed");
    assert_eq!(checked.control_version(), accepted);
    assert_eq!(checked.desired(), Desired::Run);
    assert_eq!(
        host.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn an_unsent_paused_choice_can_find_bytes_without_starting_a_transfer() {
    let (_sessions, temp, host, app) = profile();
    let torrent = Torrent::parse(TORRENT).expect("one byte");
    let task = app
        .add(host_id(), &torrent, AddOptions::default().paused())
        .expect("paused")
        .task;
    let path = crate::fixture::saved_path(
        &app,
        task,
        FileId::new(2).expect("payload"),
        temp.path().join("output/x/b"),
    );
    fs::write(path, b"a").expect("user provided bytes");
    let control_version = app.recheck(task).expect("request");
    eventually(|| {
        let current = app.task(task).expect("task");
        assert_eq!(current.desired(), Desired::Paused);
        assert_eq!(current.control_version(), control_version);
        current.completion() == Some(Completion::AllVerified)
    });
    let current = app.task(task).expect("verified");
    assert!(current.writers().all_paused());
    assert!(current.checkpoint_serial().is_some());
    assert_eq!(
        host.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}

#[test]
fn a_busy_replacement_reuses_one_candidate_on_both_retries() {
    let (_sessions, temp, host, app) = profile();
    let one = Torrent::parse(crate::fixture::SINGLE).expect("one file");
    let task = app
        .add(host_id(), &one, AddOptions::default().paused())
        .expect("add")
        .task;
    let path = temp.path().join("output/x");
    fs::rename(&path, temp.path().join("old")).expect("move");
    fs::write(&path, b"unclaimed").expect("replacement");
    app.shared
        .refuse_replacement
        .store(2, std::sync::atomic::Ordering::Release);
    let accepted = app.recheck(task).expect("check");
    eventually(|| !app.task(task).expect("pending").recheck_requested());
    assert_eq!(
        app.shared
            .refuse_replacement
            .load(std::sync::atomic::Ordering::Acquire),
        0
    );
    assert_eq!(app.task(task).expect("checked").control_version(), accepted);
    let candidate = temp.path().join("output/x(1)");
    crate::fixture::saved_path(
        &app,
        task,
        FileId::new(1).expect("payload"),
        candidate.clone(),
    );
    assert!(fs::read(candidate).expect("empty").is_empty());
    assert_eq!(fs::read(&path).expect("unclaimed"), b"unclaimed");
    assert!(!temp.path().join("output/x(2)").exists());
    assert_eq!(
        host.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
}

fn interrupted_check(cancel: bool) {
    let (_sessions, temp, host, app) = profile();
    let one = Torrent::parse(crate::fixture::SINGLE).expect("one file");
    let task = app
        .add(host_id(), &one, AddOptions::default().paused())
        .expect("paused")
        .task;
    let (notify, entered) = std::sync::mpsc::sync_channel(0);
    let (release, proceed) = std::sync::mpsc::sync_channel(0);
    let timeout = Duration::from_secs(10);
    *app.shared.before_selection.lock().expect("gate") = Some(Box::new(move || {
        notify.send(()).expect("selection");
        proceed.recv_timeout(timeout).expect("proceed");
    }));
    let accepted = app.recheck(task).expect("scan");
    entered.recv_timeout(timeout).expect("at selection");
    let original = app.task(task).expect("bound");
    assert_eq!(app.recheck(task), Ok(accepted));
    assert_eq!(app.task(task).expect("duplicate"), original);
    let path = temp.path().join("output/x");
    fs::rename(&path, temp.path().join("original")).expect("move between inspection and pin");
    fs::write(&path, b"unrelated").expect("unclaimed");
    let cancelled = cancel.then(|| app.pause(task, Some(accepted)).expect("supersede"));
    release.send(()).expect("proceed");
    eventually(|| {
        let current = app.task(task).expect("after pin");
        assert_eq!(current.desired(), Desired::Paused);
        assert_eq!(current.control_version(), cancelled.unwrap_or(accepted));
        if cancel {
            current.selection().is_none() && !current.recheck_requested()
        } else {
            current.execution() != original.execution()
                && !current.recheck_requested()
                && current.completion() == Some(Completion::Incomplete)
        }
    });
    assert_eq!(host.shutdown(timeout), Ok(ShutdownState::Clean));
    assert_eq!(fs::read(path).expect("not ours"), b"unrelated");
    assert_eq!(temp.path().join("output/x(1)").exists(), !cancel);
}

#[test]
fn losing_a_file_after_inspection_before_the_new_grant_keeps_the_request() {
    interrupted_check(false);
}

#[test]
fn a_late_file_refusal_cannot_reopen_a_cancelled_request() {
    interrupted_check(true);
}

#[test]
fn a_parked_candidate_yields_its_exclusive_lease_to_removal_and_close() {
    for remove in [true, false] {
        let (_sessions, temp, host, app) = profile();
        let one = Torrent::parse(crate::fixture::SINGLE).expect("file");
        let task = app
            .add(host_id(), &one, AddOptions::default().paused())
            .expect("add")
            .task;
        let path = temp.path().join("output/x");
        fs::rename(&path, temp.path().join("original")).expect("move");
        let count = &app.shared.refuse_replacement;
        count.store(usize::MAX, std::sync::atomic::Ordering::Release);
        let accepted = app.recheck(task).expect("check");
        eventually(|| count.load(std::sync::atomic::Ordering::Acquire) < usize::MAX);
        assert!(path.exists());
        assert!(app.task(task).expect("parked").recheck_requested());
        if remove {
            app.remove(task, Some(accepted)).expect("remove");
            eventually(|| app.task(task).expect("release").is_released());
        }
        assert_eq!(
            host.shutdown(Duration::from_secs(10)),
            Ok(ShutdownState::Clean)
        );
        assert_eq!(app.shared.scheduler.usage().expect("drained").messages, 0);
        assert!(!temp.path().join("output/x(1)").exists());
    }
}

#[test]
fn renewing_the_owner_during_replacement_keeps_one_candidate_and_one_receipt() {
    change_owner_grant(false);
}

#[test]
fn revoking_then_reauthorizing_cannot_publish_the_previous_candidate() {
    change_owner_grant(true);
}

fn change_owner_grant(revoke: bool) {
    use std::sync::atomic::Ordering;
    let (_sessions, temp, host, app) = profile();
    let one = Torrent::parse(crate::fixture::SINGLE).expect("one file");
    let id = host_id();
    let task = app
        .add(id, &one, AddOptions::default().paused())
        .expect("add")
        .task;
    let original = temp.path().join("output/x");
    fs::rename(&original, temp.path().join("away")).expect("move");
    fs::write(&original, b"foreign").expect("occupied");
    let refused = &app.shared.refuse_replacement;
    refused.store(usize::MAX, Ordering::Release);
    let key = next_window(&app);
    let requested = app.recheck(task).expect("check");
    eventually(|| refused.load(Ordering::Acquire) < usize::MAX);
    let first = temp.path().join("output/x(1)");
    assert!(first.is_file());
    let accepted = receipt(&app, key).expect("accepted");
    let principal = app.scope().principal;
    let other = crate::PrincipalId::new(2).expect("other principal");
    host.client(other).expect("other");
    host.revoke(other).expect("unrelated revocation");
    let middle = host.client(principal).expect("first renewal");
    if revoke {
        host.revoke(principal).expect("withdraw");
    }
    let current = host.client(principal).expect("second renewal");
    for stale in [&app, &middle] {
        assert_eq!(
            stale.task(task),
            Err(ProfileError::Storage(StoreFailure::Unauthorized))
        );
    }
    assert_eq!(current.recheck(task), Ok(requested));
    refused.store(0, Ordering::Release);
    eventually(|| !current.task(task).expect("pending").recheck_requested());
    crate::fixture::saved_path(
        &current,
        task,
        FileId::new(1).expect("member"),
        if revoke {
            temp.path().join("output/x(2)")
        } else {
            first.clone()
        },
    );
    let checked = current.task(task).expect("checked");
    assert_eq!(checked.desired(), Desired::Paused);
    assert_eq!(checked.control_version(), requested);
    assert_eq!(receipt(&current, key), Some(accepted));
    assert_eq!(
        host.shutdown(Duration::from_secs(10)),
        Ok(ShutdownState::Clean)
    );
    assert!(fs::read(first).expect("empty").is_empty());
    assert_eq!(fs::read(original).expect("foreign"), b"foreign");
    assert_eq!(temp.path().join("output/x(2)").exists(), revoke);
    assert!(!temp.path().join("output/x(3)").exists());
    assert_eq!(
        current.shared.scheduler.usage().expect("drained").messages,
        0
    );
}
