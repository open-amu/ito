//! A voluntary audit of a retired completion reads the original files.
//! A sound selection must retain its execution and consume no writer.

use super::*;
use crate::{Activity, VerifiedBytes};
use std::sync::mpsc::{Receiver, SyncSender};

fn gate(app: &ProfileClient) -> (Receiver<()>, SyncSender<()>) {
    let (started, held) = sync_channel(0);
    let (release, wait) = sync_channel(0);
    *app.shared
        .playback
        .1
        .after_hash
        .lock()
        .expect("recheck hook") = Some(Box::new(move || {
        started.send(()).expect("piece verified");
        wait.recv_timeout(TIMEOUT).expect("release");
    }));
    (held, release)
}

fn finished(app: &ProfileClient, id: TaskId) -> crate::Task {
    eventually(|| !app.task(id).expect("audit").recheck_requested());
    app.task(id).expect("finished")
}

mod cache;
mod capacity;
mod interruption;
mod missing;

#[test]
fn checking_a_retired_completion_needs_no_slot_even_with_eight_downloads() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    let original = app.task(task).expect("retired");
    let mut writers = Vec::new();
    for _ in 0..crate::SESSIONS.get() {
        let active = add(&app, 2).task;
        eventually(|| running(&app, active));
        writers.push((active, Arc::downgrade(&driver(&app, active))));
    }
    let accepted = app.recheck(task).expect("verify without a download slot");
    assert_ne!(accepted, original.control_version());
    let checked = finished(&app, task);
    assert_eq!(checked.revision().get(), original.revision().get() + 2);
    assert_eq!(checked.control_version(), accepted);
    assert_eq!(checked.completion(), Some(AllVerified));
    assert_eq!(checked.execution(), original.execution());
    assert_eq!(checked.latest_selection(), original.latest_selection());
    assert!(checked.writers().is_empty());
    for (active, previous) in writers {
        assert!(running(&app, active));
        assert!(Arc::ptr_eq(
            &previous.upgrade().expect("live"),
            &driver(&app, active)
        ));
    }
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn choosing_only_an_empty_file_still_waits_for_a_direct_place() {
    let (_sessions, temp, host, app) = profile();
    let empty = add(&app, 1).task;
    eventually(|| app.task(empty).expect("empty").completion() == Some(WantedOnly));
    let full = (0..crate::SESSIONS.get())
        .map(|_| complete(&app))
        .collect::<Vec<_>>();
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    let file = FileId::new(1).expect("file");
    let mut readers = full
        .iter()
        .map(|&id| app.open_reader(id, file, TIMEOUT).expect("reader"))
        .collect::<Vec<_>>();
    let original = app.task(empty).expect("retired");
    let (held, release) = gate(&app);
    let accepted = app.recheck(empty).expect("queued");
    let queued = app.task(empty).expect("still pending");
    assert!(queued.recheck_requested());
    assert_eq!(
        app.shared
            .playback
            .start_recheck(&app.shared, app.scope, &queued),
        Err(StoreFailure::Busy.into())
    );
    eventually(|| {
        app.task_view(empty).expect("queued").status.activity
            == Activity::Waiting(crate::WaitReason::Capacity)
    });
    assert_eq!(app.recheck(empty), Ok(accepted));
    assert_eq!(app.task(empty), Ok(queued));
    readers.pop().expect("release a spot").cancel();
    held.recv_timeout(TIMEOUT).expect("empty group pinned");
    assert!(app.shared.playback.reading_direct(empty));
    assert!(!app.shared.playback.has_sessions());
    assert_eq!(
        app.task_view(empty).expect("status").status.activity,
        Activity::Checking(VerifiedBytes {
            bytes: 0,
            wanted: 0
        })
    );
    release.send(()).expect("finish");
    let checked = finished(&app, empty);
    assert_eq!(checked.revision().get(), original.revision().get() + 2);
    assert_eq!(checked.completion(), Some(WantedOnly));
    assert_eq!(checked.execution(), original.execution());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(app.shared.scheduler.playback_bytes(), Ok(0));
}

#[test]
fn a_live_paused_completion_retires_before_the_first_direct_piece() {
    let (_sessions, _temp, host, app) = profile();
    let task = complete(&app);
    app.pause(task, None).expect("pause");
    eventually(|| app.task(task).expect("paused").writers().all_paused());
    let before = app.task(task).expect("old writer");
    let previous = Arc::downgrade(&driver(&app, task));
    let (held, release) = gate(&app);
    let accepted = app.recheck(task).expect("request");
    held.recv_timeout(TIMEOUT).expect("direct verification");
    let retired = app.task(task).expect("retired");
    assert!(previous.upgrade().is_none());
    assert_ne!(retired.execution(), before.execution());
    assert!(retired.writers().is_empty());
    assert!(retired.recheck_requested());
    assert!(app.shared.playback.reading_direct(task));
    assert!(!app.shared.playback.has_sessions());
    assert_eq!(app.recheck(task), Ok(accepted));
    release.send(()).expect("finish");
    let checked = finished(&app, task);
    assert_eq!(checked.desired(), Desired::Paused);
    assert_eq!(checked.control_version(), accepted);
    assert_eq!(checked.revision().get(), retired.revision().get() + 1);
    assert_eq!(checked.completion(), Some(AllVerified));
    assert_eq!(checked.execution(), retired.execution());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn running_intent_schedules_repair_after_a_bad_direct_piece() {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    let path = payload(&app, task, &temp);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    fs::write(&path, vec![b'B'; PIECE]).expect("contradict the old seal");
    let (host, app) = reopen(&temp);
    let original = app.task(task).expect("retired");
    assert_eq!(original.completion(), Some(AllVerified));
    let accepted = app.recheck(task).expect("request");
    eventually(|| running(&app, task));
    let writer = app.task(task).expect("repair picker");
    assert!(!app.shared.playback.reading_direct(task));
    assert_eq!(writer.completion(), Some(Incomplete));
    assert_eq!(writer.desired(), Desired::Run);
    assert_eq!(writer.control_version(), accepted);
    assert!(!writer.recheck_requested());
    driver(&app, task)
        .submit_piece(&writer, 0, vec![b'A'; PIECE])
        .expect("repair");
    eventually(|| app.task(task).expect("repaired").completion() == Some(AllVerified));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(fs::read(path).expect("repaired"), vec![b'A'; PIECE]);
}
