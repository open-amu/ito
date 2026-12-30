//! Returning a subscription slot must neither interrupt another stream nor
//! let a replacement bypass an in-flight call's reservation.

mod admission;
mod replay;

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

fn create(app: &ProfileClient) -> crate::Receipt {
    let (info, sources) = crate::Metainfo::extract(crate::fixture::TORRENT).expect("tiny");
    app.create(app.request().expect("request"), &info, &sources)
        .expect("create")
}

fn full(stream: &Subscription) -> Vec<TaskView> {
    let Some(ListUpdate::Full(rows)) = stream.next(Duration::ZERO).expect("full") else {
        panic!("full list required");
    };
    rows
}

fn changes(stream: &Subscription) -> Vec<TaskView> {
    let Some(ListUpdate::Changed(rows)) = stream.next(Duration::ZERO).expect("changes") else {
        panic!("changes required");
    };
    rows
}

fn applied(stream: &Subscription) -> Cursor {
    stream
        .access
        .lock()
        .expect("access")
        .cursor()
        .expect("started")
}

fn start_empty(stream: &Subscription) -> Cursor {
    assert!(full(stream).is_empty());
    applied(stream)
}

fn following(stream: &mut Stream) -> (&mut Runtime, &mut Poll) {
    let Source::Following(runtime, stage) = &mut stream.source else {
        panic!("not started");
    };
    (runtime, stage)
}

fn delivered(stream: &Stream) -> Cursor {
    let Source::Following(_, Poll::Delivered(cursor)) = stream.source else {
        panic!("missing change");
    };
    cursor
}

#[test]
fn unwinding_after_a_poll_cancels_the_stream_and_keeps_the_last_saved_cursor() {
    let (_sessions, _temp, host, app) = profile();
    let open = || app.subscribe(Filter::All);
    let _others = (0..15).map(|_| open().expect("stream")).collect::<Vec<_>>();
    let stream = open().expect("last slot");
    let start = start_empty(&stream);
    let created = add(&app, 2);
    let mut interrupted = None;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        stream.with_stream::<()>(|queue| {
            let Some(ListUpdate::Changed(rows)) = stream.poll(queue, Duration::ZERO)? else {
                panic!("missing delivery");
            };
            interrupted = Some(rows[0].record.task);
            panic!("interrupted delivery");
        })
    }));
    assert!(result.is_err());
    assert_eq!(interrupted, Some(created.task));
    assert_eq!(applied(&stream), start);
    assert_eq!(
        stream.next(Duration::ZERO).err(),
        Some(ProfileError::Cancelled)
    );
    assert_eq!(stream.next(WAIT), Err(ProfileError::Cancelled));
    let replay = open().expect("returned slot");
    assert_eq!(full(&replay)[0].record.task, created.task);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_delivery_outlives_its_client_stream_and_acknowledgment() {
    let (_sessions, _temp, host, app) = profile();
    let stream = app.subscribe(Filter::All).expect("start");
    let start = start_empty(&stream);
    let created = add(&app, 2);
    drop(app);
    let rows = changes(&stream);
    assert_eq!(applied(&stream), start);
    let cursor = stream
        .with_stream(|queue| Ok(delivered(queue)))
        .expect("pending");
    stream.next(Duration::ZERO).expect("acknowledge");
    assert_eq!(applied(&stream), cursor);
    drop(stream);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
    assert_eq!(rows[0].record.task, created.task);
}

#[test]
fn cancelling_a_poll_interrupts_only_that_subscription_and_releases_one_slot() {
    let (_sessions, _temp, host, app) = profile_with(|options| options.wait_budget(Duration::ZERO));
    let open = || app.subscribe(Filter::All);
    let others = (0..15).map(|_| open().expect("stream")).collect::<Vec<_>>();
    let stream = Arc::new(open().expect("last slot"));
    let start = start_empty(&stream);
    assert_eq!(start_empty(&others[0]), start);
    assert_eq!(open().err(), Some(BUSY));
    let (send, done) = mpsc::channel();
    let poll = Arc::clone(&stream);
    let worker = thread::spawn(move || send.send(poll.next(WAIT)).expect("return"));
    eventually(|| matches!(*stream.access.lock().expect("access"), Access::Active(_)));
    assert_eq!(stream.next(Duration::ZERO).err(), Some(BUSY));
    assert_eq!(stream.next(WAIT), Err(BUSY));
    assert_eq!(applied(&stream), start);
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
    assert_eq!(stream.next(WAIT).err(), Some(ProfileError::Cancelled));
    assert_eq!(stream.next(WAIT), Err(ProfileError::Cancelled));
    assert_eq!(applied(&stream), start);
    assert!(
        others[0]
            .next(Duration::ZERO)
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
    assert_eq!(others[0].next(WAIT).err(), Some(ProfileError::Closed));
    assert_eq!(stream.next(WAIT).err(), Some(ProfileError::Closed));
    assert_eq!(stream.next(WAIT), Err(ProfileError::Closed));
}

#[test]
fn cancellation_does_not_recycle_the_budget_of_an_active_call() {
    let (_sessions, _temp, host, app) = profile_with(|options| options.wait_budget(Duration::ZERO));
    let open = || app.subscribe(Filter::All);
    let _others = (0..15).map(|_| open().expect("stream")).collect::<Vec<_>>();
    let stream = open().expect("last slot");
    let start = start_empty(&stream);
    let created = add(&app, 2);
    let (ready, active) = mpsc::channel();
    let (release, released) = mpsc::channel();
    thread::scope(|scope| {
        let stream = &stream;
        let worker = scope.spawn(move || {
            stream.with_stream(|queue| {
                let Some(ListUpdate::Changed(rows)) = stream.poll(queue, Duration::ZERO)? else {
                    panic!("missing delivery");
                };
                assert_eq!(rows[0].record.task, created.task);
                ready.send(()).expect("ready");
                released.recv_timeout(WAIT).expect("release");
                Ok(delivered(queue))
            })
        });
        active.recv_timeout(WAIT).expect("active");
        assert_eq!(stream.next(Duration::ZERO).err(), Some(BUSY));
        assert_eq!(stream.next(WAIT), Err(BUSY));
        assert_eq!(applied(stream), start);
        stream.cancel();
        assert_eq!(open().err(), Some(BUSY));
        release.send(()).expect("cancel returned");
        assert_eq!(worker.join().expect("worker"), Err(ProfileError::Cancelled));
        assert_eq!(applied(stream), start);
        assert!(open().is_ok());
    });
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn shutdown_takes_precedence_over_busy_while_a_poll_is_still_active() {
    let (_sessions, _temp, host, app) = profile();
    let stream = app.subscribe(Filter::All).expect("start");
    let start = start_empty(&stream);
    let result = stream.with_stream(|queue| {
        thread::scope(|scope| {
            scope.spawn(|| {
                assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
                let poll = stream.next(Duration::ZERO).err();
                let second = stream.next(WAIT).err();
                assert_eq!(
                    [poll, second],
                    [Some(ProfileError::Closed), Some(ProfileError::Closed)]
                );
            });
        });
        stream.poll(queue, Duration::ZERO)
    });
    assert_eq!(result.err(), Some(ProfileError::Closed));
    assert_eq!(applied(&stream), start);
}

fn pending_change(app: &ProfileClient) -> (Subscription, Cursor, Cursor) {
    let stream = app.subscribe(Filter::All).expect("start");
    let start = start_empty(&stream);
    add(app, 2);
    let rows = changes(&stream);
    let cursor = stream
        .with_stream(|queue| Ok(delivered(queue)))
        .expect("delivered");
    assert_eq!(
        rows.last().expect("row").record.sequence.get(),
        cursor.scanned()
    );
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
        Ok(following(queue).0.acknowledge(stream.scope, cursor)?)
    });
    assert_eq!(result, Err(ProfileError::Closed));
    assert_eq!(applied(&stream), start);
}

#[test]
fn cancelling_an_acknowledgment_before_delivery_preserves_the_previous_cursor() {
    let (_sessions, _temp, host, app) = profile();
    let (stream, start, cursor) = pending_change(&app);
    let result = stream.with_stream(|queue| {
        following(queue).0.acknowledge(stream.scope, cursor)?;
        assert_eq!(following(queue).0.last_applied(), cursor);
        thread::scope(|scope| {
            scope.spawn(|| stream.cancel());
        });
        Ok(())
    });
    assert_eq!(result, Err(ProfileError::Cancelled));
    assert_eq!(applied(&stream), start);
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}

#[test]
fn a_staged_backup_does_not_delay_cancellation_of_an_event_wait() {
    let (_sessions, temp, host, app) = profile();
    let stream = app.subscribe(Filter::All).expect("start");
    let start = start_empty(&stream);
    crate::fixture::backup::during(&host, &temp.path().join("db/copy.db"), || {
        let (returned, wait) = mpsc::sync_channel(1);
        thread::scope(|scope| {
            scope.spawn(|| returned.send(stream.next(WAIT)).expect("poll"));
            eventually(|| matches!(*stream.access.lock().expect("access"), Access::Active(_)));
            stream.cancel();
            assert_eq!(
                wait.recv_timeout(Duration::from_millis(500))
                    .expect("interrupted")
                    .err(),
                Some(ProfileError::Cancelled)
            );
            assert_eq!(applied(&stream), start);
        });
    });
    assert_eq!(host.shutdown(WAIT), Ok(ShutdownState::Clean));
}
