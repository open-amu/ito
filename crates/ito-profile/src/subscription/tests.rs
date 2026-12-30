//! Returning a subscription slot must neither interrupt another stream nor
//! let a replacement bypass an in-flight call's reservation.

use super::*;
use crate::{
    ShutdownState, StoreFailure,
    fixture::{add, eventually, profile},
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
    let (_sessions, _temp, host, app) = profile();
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
    let (_sessions, _temp, host, app) = profile();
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
