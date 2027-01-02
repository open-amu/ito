//! Stop after the final hash with the shared lock still held. The read
//! cannot confirm a newer intent or survive the loss of the original grant.

use super::*;

fn held_check(app: &ProfileClient, task: TaskId) -> (crate::Task, SyncSender<()>) {
    let (held, release) = gate(app);
    let version = app.recheck(task).expect("accept");
    held.recv_timeout(TIMEOUT).expect("hash");
    let pending = app.task(task).expect("pending");
    assert!(pending.recheck_requested());
    assert_eq!(pending.control_version(), version);
    assert_eq!(app.recheck(task), Ok(version));
    assert_eq!(app.task(task), Ok(pending.clone()));
    assert_eq!(
        app.task_view(task).expect("status").status.activity,
        Activity::Checking(VerifiedBytes {
            bytes: PIECE as u64,
            wanted: PIECE as u64,
        })
    );
    assert!(app.shared.scheduler.playback_bytes().expect("media") > PIECE);
    assert!(app.shared.playback.reading_direct(task));
    (pending, release)
}

#[test]
fn a_second_pause_and_removal_fence_late_results_and_respect_the_pin() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    for desired in [Desired::Run, Desired::Paused] {
        let (pending, release) = held_check(&app, task);
        assert_eq!(pending.desired(), desired);
        let paused = app
            .pause(task, Some(pending.control_version()))
            .expect("interrupt");
        assert_ne!(paused, pending.control_version());
        let current = app.task(task).expect("paused");
        assert_eq!(current.desired(), Desired::Paused);
        assert!(!current.recheck_requested());
        assert_eq!(current.revision().get(), pending.revision().get() + 1);
        release.send(()).expect("late reply");
        eventually(|| !app.shared.playback.reading_direct(task));
        assert_eq!(app.shared.scheduler.playback_bytes(), Ok(0));
        assert_eq!(app.task(task), Ok(current));
    }
    let (pending, release) = held_check(&app, task);
    let removed = app
        .remove(task, Some(pending.control_version()))
        .expect("remove");
    let deleting = app.task(task).expect("removing");
    assert_eq!(deleting.desired(), Desired::Removed);
    assert!(!deleting.is_released());
    assert!(!deleting.recheck_requested());
    release.send(()).expect("late reply");
    eventually(|| app.task(task).expect("released").is_released());
    assert_eq!(app.task(task).expect("removed").control_version(), removed);
    assert_eq!(app.shared.scheduler.playback_bytes(), Ok(0));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn shutdown_keeps_the_request_and_reopen_verifies_again_even_when_paused() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    let path = payload(&app, task, &temp);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    app.pause(task, None).expect("pause");
    let (pending, release) = held_check(&app, task);
    assert_eq!(host.shutdown(Duration::ZERO), Ok(ShutdownState::TimedOut));
    release.send(()).expect("close");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(app.shared.scheduler.playback_bytes(), Ok(0));

    fs::write(path, vec![b'B'; PIECE]).expect("damage while shut down");
    let (host, app) = reopen(&temp);
    let result = finished(&app, task);
    assert_eq!(result.desired(), Desired::Paused);
    assert_eq!(result.completion(), None);
    assert_eq!(result.execution(), pending.execution());
    assert_eq!(result.revision().get(), pending.revision().get() + 1);
    assert_eq!(result.control_version(), pending.control_version());
    assert!(result.writers().is_empty());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn a_renewed_recheck_cannot_inherit_the_previous_workers_refusal() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    app.pause(task, None).expect("pause");

    // A worker can finish between the sweep and the next admission.
    // Force that order using the real registry, store and coordinator.
    use ito_ports::watch::WatchStore;
    let (started, held) = sync_channel(0);
    let (release, wait) = sync_channel(0);
    *app.shared.playback.1.after_sweep.lock().expect("hook") = Some(Box::new(move || {
        started.send(()).expect("swept");
        wait.recv_timeout(TIMEOUT).expect("admit");
    }));
    app.shared.store.wake();
    held.recv_timeout(TIMEOUT).expect("swept");
    let version = app.recheck(task).expect("request");
    let pending = app.task(task).expect("pending");
    assert!(pending.recheck_requested());
    let renewed = host.client(app.scope.principal).expect("renew");
    app.shared
        .playback
        .start_recheck(&app.shared, app.scope, &pending)
        .expect("old worker");
    eventually(|| app.shared.playback.idle(task));
    assert_eq!(app.task(task), Err(StoreFailure::Unauthorized.into()));
    assert_eq!(renewed.task(task), Ok(pending.clone()));
    assert_eq!(renewed.recheck(task), Ok(version));
    release.send(()).expect("admit");
    let result = finished(&renewed, task);
    assert_eq!(result.desired(), Desired::Paused);
    assert_eq!(result.execution(), pending.execution());
    assert_eq!(result.control_version(), version);
    assert_eq!(result.revision().get(), pending.revision().get() + 1);
    assert!(!result.recheck_requested());
    assert_eq!(result.completion(), Some(AllVerified));
    assert!(result.writers().is_empty());
    // Commit precedes physical release. Check the exact balance at retirement.
    eventually(|| !renewed.shared.playback.reading_direct(task));
    assert_eq!(renewed.shared.scheduler.playback_bytes(), Ok(0));
    assert_eq!(app.task(task), Err(StoreFailure::Unauthorized.into()));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn a_direct_successor_cannot_replace_a_panicked_worker_or_lose_a_terminal_error() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    let record = app.task(task).expect("retired");
    let group = Group {
        task,
        scope: app.scope,
        selection: record.direct_playback().expect("selection"),
        control_version: record.control_version(),
        direct: true,
    };
    for failure in [
        StoreFailure::Corrupt.into(),
        StoreFailure::Closed.into(),
        StoreFailure::WrongEpoch.into(),
        ProfileError::Thread,
    ] {
        let error = failure.clone();
        let join = thread::spawn(move || {
            if error == ProfileError::Thread {
                panic!("worker lost");
            }
            Err(error)
        });
        eventually(|| join.is_finished());
        let mut slot = WorkerSlot::Active(PlaybackWorker {
            group,
            wake: Arc::default(),
            join,
        });
        assert_eq!(slot.reap(), Err(failure));
        assert!(matches!(slot, WorkerSlot::Failed));
    }
    assert_eq!(app.task(task), Ok(record));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn revoking_the_caller_before_commit_cannot_consume_the_request() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    let path = payload(&app, task, &temp);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    app.pause(task, None).expect("pause");
    let (pending, release) = held_check(&app, task);
    let principal = PrincipalId::new(1).expect("owner");
    host.revoke(principal).expect("revoke");
    release.send(()).expect("stale result");
    eventually(|| !app.shared.playback.reading_direct(task));
    assert_eq!(app.shared.task(task), Ok(pending.clone()));
    assert_eq!(app.shared.scheduler.playback_bytes(), Ok(0));
    assert_eq!(app.task(task), Err(StoreFailure::Unauthorized.into()));
    fs::write(path, vec![b'B'; PIECE]).expect("damage before new grant");
    let renewed = host.client(principal).expect("new grant");
    let fresh = finished(&renewed, task);
    assert_eq!(fresh.control_version(), pending.control_version());
    assert_eq!(fresh.completion(), None);
    assert!(fresh.writers().is_empty());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[cfg(unix)]
#[test]
fn moving_the_file_after_the_final_hash_cannot_publish_a_success_on_old_pins() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    let path = payload(&app, task, &temp);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    app.pause(task, None).expect("pause");
    let (pending, release) = held_check(&app, task);
    let old = temp.path().join("old");
    fs::rename(&path, &old).expect("move under the same lease");
    fs::write(&path, b"other file").expect("not ours");
    release.send(()).expect("late hash");
    let result = finished(&app, task);
    assert_eq!(result.control_version(), pending.control_version());
    assert_eq!(result.completion(), Some(Incomplete));
    assert_eq!(result.desired(), Desired::Paused);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(fs::read(old).expect("moved"), vec![b'A'; PIECE]);
    assert_eq!(fs::read(path).expect("foreign"), b"other file");
}
