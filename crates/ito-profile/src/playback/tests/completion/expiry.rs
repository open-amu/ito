//! Advance only the worker's idle scan while one charged reply is in transit.
//! A sibling keeps the worker alive but never the first reader's lease.

use super::*;
use std::time::Instant;

fn wake(app: &ProfileClient, task: TaskId) -> Arc<PlaybackWake> {
    let sessions = app.shared.playback.0.lock().expect("sessions");
    let WorkerSlot::Active(worker) = &sessions[&task.get()].worker else {
        panic!("no worker")
    };
    worker.wake.clone()
}

#[test]
fn shutdown_after_receiving_bytes_blocks_copy_even_while_the_worker_still_holds_the_grant() {
    shutdown_before_copy(false);
}

#[test]
fn a_direct_reply_in_transit_cannot_outlive_shutdown() {
    shutdown_before_copy(true);
}

fn shutdown_before_copy(direct: bool) {
    let (_sessions, temp, host, app) = profile();
    let task = complete(&app);
    let (host, app) = if direct {
        assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
        reopen(&temp)
    } else {
        (host, app)
    };
    let host = Arc::new(host);
    let reader = app
        .open_reader(task, FileId::new(1).expect("file"), TIMEOUT)
        .expect("reader");
    let worker = wake(&app, task);
    let (proceed, hold) = sync_channel(1);
    *worker.after_reply.lock().expect("worker gate") = Some(Box::new(move || {
        hold.recv_timeout(TIMEOUT).expect("release grant");
    }));
    let closing = host.clone();
    *worker.before_delivery.lock().expect("delivery gate") = Some(Box::new(move || {
        assert_eq!(
            closing.shutdown(Duration::ZERO),
            Ok(ShutdownState::TimedOut)
        );
    }));
    let mut output = [9];
    let result = reader.read_at(0, &mut output, TIMEOUT);
    proceed.send(()).expect("continue");
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!((result, output), (Err(ProfileError::Closed), [9]));
    assert_eq!(app.shared.scheduler.playback_bytes(), Ok(0));
    assert!(app.shared.playback.0.lock().expect("joined").is_empty());
}

#[test]
fn expiry_before_copy_reacquires_the_same_file_even_with_a_sibling() {
    let (_sessions, _temp, host, app) = profile();
    let task = complete(&app);
    let file = FileId::new(1).expect("single file");
    for paired in [true, false] {
        let reader = app
            .open_reader(task, file, Duration::from_secs(10))
            .expect("reader");
        let opened = Instant::now();
        let original = wake(&app, task);
        while Instant::now() == opened {
            thread::yield_now();
        }
        let sibling = paired.then(|| {
            app.open_reader(task, file, Duration::from_secs(10))
                .expect("sibling")
        });
        *original.before_copy.lock().expect("gate") = Some(opened + Duration::from_secs(30));
        let mut output = [9];
        assert_eq!(
            reader.read_at(0, &mut output, TIMEOUT),
            Ok(ReadStatus::Ready)
        );
        assert_eq!(output, *b"A");
        assert_eq!(app.shared.scheduler.playback_bytes(), Ok(0));
        if let Some(sibling) = sibling {
            assert!(Arc::ptr_eq(&original, &wake(&app, task)));
            output.fill(9);
            assert_eq!(
                sibling.read_at(1, &mut output, TIMEOUT),
                Ok(ReadStatus::Ready)
            );
            assert_eq!(output, *b"A");
        }
        reader.cancel();
        eventually(|| app.shared.playback.idle(task));
    }
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn successful_delivery_extends_the_lease_then_idle_expiry_releases_it_without_a_new_read() {
    let (_sessions, _temp, host, app) = profile();
    let task = complete(&app);
    let file = FileId::new(1).expect("single file");
    let reader = app.open_reader(task, file, TIMEOUT).expect("reader");
    let first = wake(&app, task);
    let mut output = [9];
    for offset in [0, 1, 2] {
        let before = Instant::now();
        while Instant::now() == before {
            thread::yield_now();
        }
        output.fill(9);
        assert_eq!(
            reader.read_at(offset, &mut output, TIMEOUT),
            Ok(ReadStatus::Ready)
        );
        assert_eq!(output, *b"A");
        first.advance_to(before + Duration::from_secs(30));
        assert!(Arc::ptr_eq(&first, &wake(&app, task)));
    }
    first.advance_to(Instant::now() + Duration::from_secs(30));
    eventually(|| app.shared.playback.idle(task));
    output.fill(9);
    assert_eq!(
        reader.read_at(0, &mut output, TIMEOUT),
        Ok(ReadStatus::Ready)
    );
    assert_eq!(output, *b"A");
    let second = wake(&app, task);
    assert!(!Arc::ptr_eq(&first, &second));
    second.advance_to(Instant::now() + Duration::from_secs(30));
    eventually(|| app.shared.playback.idle(task));
    let current = app.task(task).expect("writer");
    app.remove(
        app.request().expect("request"),
        task,
        current.control_version(),
    )
    .expect("remove");
    eventually(|| app.task(task).expect("released").is_released());
    output.fill(9);
    assert_eq!(
        reader.read_at(0, &mut output, TIMEOUT),
        Err(ProfileError::ReaderClosed)
    );
    assert_eq!(output, [9]);
    assert_eq!(
        app.open_reader(task, file, TIMEOUT).err(),
        Some(ProfileError::ReaderClosed)
    );
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn cancellation_during_idle_reacquisition_preserves_the_buffer_and_releases_the_slot() {
    let (_sessions, _temp, host, app) = profile();
    let task = complete(&app);
    let file = FileId::new(1).expect("single file");
    let reader = app.open_reader(task, file, TIMEOUT).expect("reader");
    wake(&app, task).advance_to(Instant::now() + Duration::from_secs(30));
    eventually(|| app.shared.playback.idle(task));
    let edit = app.shared.exclusive(task).expect("hold reacquisition");
    let (entered, blocked) = sync_channel(0);
    *app.shared.before_retry.lock().expect("gate") = Some(Box::new(move || {
        entered.send(()).expect("retry");
    }));
    thread::scope(|scope| {
        let waiting = scope.spawn(|| {
            let mut output = [9];
            (reader.read_at(0, &mut output, TIMEOUT), output)
        });
        blocked
            .recv_timeout(TIMEOUT)
            .expect("reacquisition waiting");
        reader.cancel();
        reader.cancel();
        assert_eq!(
            waiting.join().expect("caller"),
            (Err(ProfileError::Cancelled), [9])
        );
    });
    drop(edit);
    assert!(app.shared.playback.idle(task));
    assert_eq!(app.shared.scheduler.playback_bytes(), Ok(0));
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn a_new_intent_or_grant_cannot_revive_an_idle_reader() {
    let (_sessions, _temp, host, app) = profile();
    let task = complete(&app);
    let file = FileId::new(1).expect("single file");
    let reader = app.open_reader(task, file, TIMEOUT).expect("reader");
    wake(&app, task).advance_to(Instant::now() + Duration::from_secs(30));
    eventually(|| app.shared.playback.idle(task));
    let key = || app.request().expect("request");
    let paused = app
        .pause(
            key(),
            task,
            app.task(task).expect("writer").control_version(),
        )
        .expect("pause");
    app.resume(key(), task, paused.control_version)
        .expect("resume");
    let mut output = [9];
    assert_eq!(
        reader.read_at(0, &mut output, TIMEOUT),
        Err(ProfileError::ReaderClosed)
    );
    assert_eq!(output, [9]);
    let next = app.open_reader(task, file, TIMEOUT).expect("new intent");
    assert_eq!(
        app.open_reader(task, FileId::new(2).expect("outside selection"), TIMEOUT)
            .err(),
        Some(ProfileError::ReaderClosed)
    );
    wake(&app, task).advance_to(Instant::now() + Duration::from_secs(30));
    eventually(|| app.shared.playback.idle(task));
    host.revoke(app.scope.principal).expect("withdraw grant");
    assert_eq!(
        next.read_at(0, &mut output, TIMEOUT),
        Err(ProfileError::Storage(StoreFailure::Unauthorized))
    );
    assert_eq!(output, [9]);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
}

#[test]
fn only_the_last_cancelled_reacquisition_withdraws_a_parked_tasks_demand() {
    let (_sessions, _temp, host, app) = profile();
    let task = complete(&app);
    let file = FileId::new(1).expect("one file");
    let readers = [(); 2].map(|()| app.open_reader(task, file, TIMEOUT).expect("reader"));
    wake(&app, task).advance_to(Instant::now() + Duration::from_secs(30));
    eventually(|| app.shared.playback.idle(task));
    // Hold the writers at the final edit so priority cannot admit the repair
    // while the callers are stopped between their queue and retry.
    let mut edits = Vec::new();
    for _ in 0..crate::SESSIONS.get() {
        let active = add(&app, 2).task;
        eventually(|| running(&app, active));
        edits.push(app.shared.exclusive(active).expect("hold writer"));
    }
    let parked = app.task(task).expect("retired");
    assert_eq!(parked.creation(), Creation::Ready);
    assert!(parked.inherited_selection());
    // On a sealed file idle renewal now needs no slot. Model a committed
    // damage report so the two renewals must both wait for repair.
    use ito_ports::playback::PlaybackStore;
    let store = &app.shared.store;
    let grant = store
        .playback_grant(
            app.scope,
            task,
            parked.direct_playback().expect("eligible"),
            file,
        )
        .expect("grant");
    let plan = ito_ports::store::CommitPlan::invalidate_completion(&parked, 0).expect("damage");
    store
        .invalidate_completion(app.scope, grant, plan)
        .expect("withdraw");
    let parked = app.task(task).expect("repair waiting");
    assert!(parked.completion().is_none());
    let pending = || {
        app.shared
            .demand
            .reader_pending(&parked, app.shared.demand.now())
    };
    assert!(!pending());
    // An interrupted call loses its reference without cancelling the reader.
    // The same reader must be able to join the next wait below.
    let shared = Arc::clone(&app.shared);
    let queued = parked.clone();
    *app.shared.before_retry.lock().expect("retry gate") = Some(Box::new(move || {
        assert!(shared.demand.reader_pending(&queued, shared.demand.now()));
        std::panic::panic_any(task);
    }));
    let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        readers[0].read_at(0, &mut [9], TIMEOUT)
    }))
    .expect_err("interrupted renewal");
    assert_eq!(interrupted.downcast_ref::<TaskId>(), Some(&task));
    assert!(!pending());

    let mut after_cancel = Vec::new();
    thread::scope(|scope| {
        let waits = readers.each_ref().map(|reader| {
            let (seen, queued) = sync_channel(1);
            let (release, gate) = sync_channel(1);
            *app.shared.before_retry.lock().expect("gate") = Some(Box::new(move || {
                seen.send(()).expect("queued");
                gate.recv_timeout(TIMEOUT).expect("release");
            }));
            let waiting = scope.spawn(move || {
                let mut byte = [9];
                (reader.read_at(0, &mut byte, TIMEOUT), byte)
            });
            queued.recv_timeout(TIMEOUT).expect("waiting for a slot");
            assert!(pending());
            (release, waiting)
        });
        for (reader, (release, waiting)) in readers.iter().zip(waits) {
            assert!(pending());
            reader.cancel();
            let remaining = pending();
            after_cancel.push(remaining);
            reader.cancel();
            assert_eq!(pending(), remaining);
            release.send(()).expect("release");
            assert_eq!(
                waiting.join().expect("caller"),
                (Err(ProfileError::Cancelled), [9])
            );
        }
    });
    let requested = pending();
    drop(edits);
    assert_eq!(host.shutdown(TIMEOUT), Ok(ShutdownState::Clean));
    assert_eq!(
        after_cancel,
        [true, false],
        "cancel returned before withdrawal"
    );
    assert!(!requested, "a cancelled reader still requests a session");
}
