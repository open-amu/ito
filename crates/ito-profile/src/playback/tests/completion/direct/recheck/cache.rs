//! A reader can cache the next selected piece. If the file changes
//! before the scan reaches it, the reader's earlier proof is insufficient.

use super::*;
use std::time::Instant;

#[test]
fn a_sparse_choice_audits_the_last_selected_file_under_its_own_grant() {
    let (_sessions, temp, host, app) = profile();
    let files = [1, 3, 4].map(|id| FileId::new(id).expect("file"));
    let task = app
        .add(
            crate::fixture::host_id(),
            &crate::playback::tests::queueing::four_files(),
            crate::AddOptions::new(crate::FileChoice::Only(files.to_vec())),
        )
        .expect("sparse choice")
        .task;
    eventually(|| running(&app, task));
    for index in [0, 2, 3] {
        let current = app.task(task).expect("running");
        let binding = current.writers().bindings().next().expect("bound");
        let owner = driver(&app, task);
        owner
            .submit_piece(&current, index, vec![b'A'; PIECE])
            .expect("submit");
        eventually(|| {
            owner.have(binding, index) == Ok(true) && owner.pump(binding).expect("settled").idle
        });
    }
    eventually(|| app.task(task).expect("wanted").completion() == Some(WantedOnly));
    let last = crate::fixture::saved_path(&app, task, files[2], temp.path().join("output/x/d"));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    app.pause(task, None).expect("pause");
    let before = app.task(task).expect("paused");
    assert_eq!(
        before.progress().expect("progress").wanted_bytes(),
        3 * PIECE as u64
    );
    app.recheck(task).expect("sparse audit");
    let sound = finished(&app, task);
    assert_eq!(sound.progress(), before.progress());
    assert_eq!(sound.execution(), before.execution());
    assert_eq!(sound.revision().get(), before.revision().get() + 2);
    let (held, release) = gate(&app);
    let accepted = app.recheck(task).expect("check again");
    held.recv_timeout(TIMEOUT).expect("first file checked");
    let pending = app.task(task).expect("queued");
    assert_eq!(app.recheck(task), Ok(accepted));
    assert_eq!(app.task(task), Ok(pending));
    assert_eq!(
        app.task_view(task).expect("progress").status.activity,
        Activity::Checking(VerifiedBytes {
            bytes: PIECE as u64,
            wanted: 3 * PIECE as u64,
        })
    );
    let charge = app
        .shared
        .scheduler
        .playback_bytes()
        .expect("one proof and cache");
    let (group, wake) = {
        let registrations = app.shared.playback.0.lock().expect("workers");
        let WorkerSlot::Active(worker) = &registrations[&task.get()].worker else {
            panic!("direct owner");
        };
        assert!(worker.group.direct);
        (worker.group, Arc::clone(&worker.wake))
    };
    let first = app
        .shared
        .playback
        .enqueue(
            &app.shared,
            group,
            ReaderFile::Playback(files[2]),
            Instant::now() + TIMEOUT,
            None,
        )
        .expect("join current worker");
    let (second, resume) = gate(&app);
    release.send(()).expect("open and scan another piece");
    second.recv_timeout(TIMEOUT).expect("second piece");
    let lease = first
        .result
        .recv_timeout(TIMEOUT)
        .expect("reply")
        .expect("open");
    assert!(Arc::ptr_eq(&lease.wake, &wake));
    let reader = PlaybackReader::new(
        &app.shared,
        group,
        ReaderFile::Playback(files[2]),
        crate::playback::reader::ReaderLease::new(lease, false),
    );
    let (copied, wait) = sync_channel(1);
    *wake.after_reply.lock().expect("before scan") = Some(Box::new(move || {
        wait.recv_timeout(TIMEOUT).expect("copy complete");
    }));
    thread::scope(|scope| {
        let caller = scope.spawn(|| {
            let mut byte = [0];
            assert_eq!(reader.read_at(0, &mut byte, TIMEOUT), Ok(ReadStatus::Ready));
            assert_eq!(byte, [b'A']);
        });
        eventually(|| wake.read_pending());
        resume.send(()).expect("read last piece before scan");
        caller.join().expect("delivered");
    });
    assert_eq!(app.shared.scheduler.playback_bytes(), Ok(charge));
    fs::write(&last, vec![b'A'; PIECE - 1]).expect("truncate the cached piece");
    reader.cancel();
    copied.send(()).expect("scan last piece again");
    let damaged = finished(&app, task);
    assert_eq!(damaged.completion(), None);
    assert_eq!(damaged.revision().get(), sound.revision().get() + 2);
    assert_eq!(damaged.control_version(), accepted);
    assert_eq!(damaged.execution(), before.execution());
    assert_eq!(damaged.desired(), Desired::Paused);
    assert!(damaged.writers().is_empty());
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    let (host, app) = reopen(&temp);
    assert_eq!(app.task(task), Ok(damaged));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}
