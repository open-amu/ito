//! Returning a subscription slot must neither interrupt another stream nor
//! let a replacement bypass an in-flight call's reservation.

mod admission;

use super::*;
use crate::{
    ShutdownState, StoreFailure,
    fixture::{add, eventually, profile, profile_with},
};
use ito_ports::watch::WatchStore;
use std::{
    sync::{Arc, mpsc},
    thread,
    time::Instant,
};

const WAIT: Duration = Duration::from_secs(20);
const BUSY: ProfileError = ProfileError::Storage(StoreFailure::Busy);

#[test]
fn unwinding_after_a_poll_cancels_the_stream_and_keeps_the_last_saved_cursor() {
    let (_sessions, _temp, host, app) = profile();
    let start = app.snapshot(Filter::All).expect("snapshot").cursor();
    let open = || app.subscribe(start, NonZeroU16::MIN);
    let _others = (0..15).map(|_| open().expect("stream")).collect::<Vec<_>>();
    let stream = open().expect("last slot");
    let created = add(&app, 2);
    let mut interrupted = None;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        stream.with_stream::<()>(|queue| {
            let batch = stream.poll(queue, Duration::ZERO)?.expect("delivery");
            let durable = batch.durable.expect("change");
            interrupted = Some(durable.changes()[0].task);
            panic!("interrupted delivery");
        })
    }));
    assert!(result.is_err());
    assert_eq!(interrupted, Some(created.task));
    assert_eq!(stream.last_applied(), start);
    assert_eq!(
        stream.next_batch(Duration::ZERO).err(),
        Some(ProfileError::Cancelled)
    );
    assert_eq!(stream.acknowledge(start), Err(ProfileError::Cancelled));
    let replay = open().expect("returned slot");
    let batch = replay
        .next_batch(Duration::ZERO)
        .expect("poll")
        .expect("replay");
    assert_eq!(
        batch.durable.expect("change").changes()[0].task,
        created.task
    );
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_delivery_outlives_its_client_stream_and_acknowledgment() {
    let (_sessions, _temp, host, app) = profile();
    let mut view = app.snapshot(Filter::All).expect("snapshot");
    let stream = app
        .subscribe(view.cursor(), NonZeroU16::MIN)
        .expect("start");
    let created = add(&app, 2);
    drop(app);
    let batch = stream
        .next_batch(Duration::ZERO)
        .expect("poll")
        .expect("change");
    let durable = batch.durable.expect("durable");
    view.apply(&durable).expect("save");
    stream.acknowledge(view.cursor()).expect("acknowledge");
    assert_eq!(stream.last_applied(), view.cursor());
    drop(stream);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(durable.changes()[0].task, created.task);
}

#[test]
fn cancelling_a_poll_interrupts_only_that_subscription_and_releases_one_slot() {
    let (_sessions, _temp, host, app) = profile_with(|options| options.wait_budget(Duration::ZERO));
    let start = app.snapshot(Filter::All).expect("snapshot").cursor();
    let open = || app.subscribe(start, NonZeroU16::MIN);
    let others = (0..15).map(|_| open().expect("stream")).collect::<Vec<_>>();
    let stream = Arc::new(open().expect("last slot"));
    assert_eq!(open().err(), Some(BUSY));
    let (send, done) = mpsc::channel();
    let poll = Arc::clone(&stream);
    let worker = thread::spawn(move || send.send(poll.next_batch(WAIT)).expect("return"));
    eventually(|| matches!(*stream.access.lock().expect("access"), Access::Active(_)));
    assert_eq!(stream.next_batch(Duration::ZERO).err(), Some(BUSY));
    assert_eq!(stream.acknowledge(start), Err(BUSY));
    assert_eq!(stream.last_applied(), start);
    let generation = app.shared.store.register().expect("before cancellation");
    let before = Instant::now();
    stream.cancel();
    stream.cancel();
    let result = done
        .recv_timeout(Duration::from_millis(500))
        .expect("interrupted");
    assert!(before.elapsed() < Duration::from_millis(750));
    assert_eq!(result.err(), Some(ProfileError::Cancelled));
    assert_ne!(app.shared.store.register().expect("wake"), generation);
    worker.join().expect("worker");
    assert_eq!(stream.next_batch(WAIT).err(), Some(ProfileError::Cancelled));
    assert_eq!(stream.acknowledge(start), Err(ProfileError::Cancelled));
    assert_eq!(stream.last_applied(), start);
    assert!(
        others[0]
            .next_batch(Duration::ZERO)
            .expect("unaffected")
            .is_none()
    );
    let replacement = open().expect("cancelled slot");
    assert_eq!(open().err(), Some(BUSY));
    replacement.cancel();
    let last = open().expect("idle cancellation");
    assert_eq!(open().err(), Some(BUSY));
    drop(last);
    assert!(open().is_ok());
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(others[0].next_batch(WAIT).err(), Some(ProfileError::Closed));
    assert_eq!(stream.next_batch(WAIT).err(), Some(ProfileError::Closed));
    assert_eq!(stream.acknowledge(start), Err(ProfileError::Closed));
}

#[test]
fn cancellation_does_not_recycle_the_budget_of_an_active_call() {
    let (_sessions, _temp, host, app) = profile_with(|options| options.wait_budget(Duration::ZERO));
    let start = app.snapshot(Filter::All).expect("snapshot").cursor();
    let open = || app.subscribe(start, NonZeroU16::MIN);
    let _others = (0..15).map(|_| open().expect("stream")).collect::<Vec<_>>();
    let stream = open().expect("last slot");
    let created = add(&app, 2);
    let (ready, active) = mpsc::channel();
    let (release, released) = mpsc::channel();
    thread::scope(|scope| {
        let stream = &stream;
        let worker = scope.spawn(move || {
            stream.with_stream(|queue| {
                let batch = stream.poll(queue, Duration::ZERO)?.expect("delivery");
                let durable = batch.durable.expect("change");
                assert_eq!(durable.changes()[0].task, created.task);
                ready.send(()).expect("ready");
                released.recv_timeout(WAIT).expect("release");
                Ok(durable.cursor())
            })
        });
        active.recv_timeout(WAIT).expect("active");
        assert_eq!(stream.next_batch(Duration::ZERO).err(), Some(BUSY));
        assert_eq!(stream.acknowledge(start), Err(BUSY));
        stream.cancel();
        assert_eq!(open().err(), Some(BUSY));
        release.send(()).expect("cancel returned");
        assert_eq!(worker.join().expect("worker"), Err(ProfileError::Cancelled));
        assert_eq!(stream.last_applied(), start);
        assert!(open().is_ok());
    });
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn shutdown_takes_precedence_over_busy_while_a_poll_is_still_active() {
    let (_sessions, _temp, host, app) = profile();
    let start = app.snapshot(Filter::All).expect("snapshot").cursor();
    let stream = app.subscribe(start, NonZeroU16::MIN).expect("start");
    let result = stream.with_stream(|queue| {
        thread::scope(|scope| {
            scope.spawn(|| {
                assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
                let poll = stream.next_batch(Duration::ZERO).err();
                let ack = stream.acknowledge(start).err();
                assert_eq!(
                    [poll, ack],
                    [Some(ProfileError::Closed), Some(ProfileError::Closed)]
                );
            });
        });
        stream.poll(queue, Duration::ZERO)
    });
    assert_eq!(result.err(), Some(ProfileError::Closed));
    assert_eq!(stream.last_applied(), start);
}

fn pending_change(app: &ProfileClient) -> (Subscription, Cursor, Cursor) {
    let start = app.snapshot(Filter::All).expect("snapshot").cursor();
    let stream = app.subscribe(start, NonZeroU16::MIN).expect("start");
    add(app, 2);
    let batch = stream
        .next_batch(Duration::ZERO)
        .expect("poll")
        .expect("batch");
    let cursor = batch.durable.expect("change").cursor();
    assert_ne!(cursor, start);
    (stream, start, cursor)
}

#[test]
fn shutdown_after_admission_returns_closed_to_an_active_acknowledgment() {
    let (_sessions, _temp, host, app) = profile();
    let (stream, start, cursor) = pending_change(&app);
    let result = stream.with_stream(|queue| {
        thread::scope(|scope| {
            scope.spawn(|| assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean)));
        });
        Ok(queue.runtime.acknowledge(stream.scope, cursor)?)
    });
    assert_eq!(result, Err(ProfileError::Closed));
    assert_eq!(stream.last_applied(), start);
}

#[test]
fn cancelling_an_acknowledgment_before_delivery_preserves_the_previous_cursor() {
    let (_sessions, _temp, host, app) = profile();
    let (stream, start, cursor) = pending_change(&app);
    let result = stream.with_stream(|queue| {
        queue.runtime.acknowledge(stream.scope, cursor)?;
        assert_eq!(queue.runtime.last_applied(), cursor);
        thread::scope(|scope| {
            scope.spawn(|| stream.cancel());
        });
        Ok(())
    });
    assert_eq!(result, Err(ProfileError::Cancelled));
    assert_eq!(stream.last_applied(), start);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_staged_backup_does_not_delay_cancellation_of_an_event_wait() {
    let (_sessions, temp, host, app) = profile();
    let start = app.snapshot(Filter::All).expect("snapshot").cursor();
    let stream = app.subscribe(start, NonZeroU16::MIN).expect("start");
    crate::fixture::backup::during(&host, &temp.path().join("db/copy.db"), || {
        let (returned, wait) = mpsc::sync_channel(1);
        thread::scope(|scope| {
            scope.spawn(|| returned.send(stream.next_batch(WAIT)).expect("poll"));
            eventually(|| matches!(*stream.access.lock().expect("access"), Access::Active(_)));
            stream.cancel();
            assert_eq!(
                wait.recv_timeout(Duration::from_millis(500))
                    .expect("interrupted")
                    .err(),
                Some(ProfileError::Cancelled)
            );
            assert_eq!(stream.last_applied(), start);
        });
    });
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}
