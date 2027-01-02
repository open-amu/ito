//! Hold workers at explicit barriers so duplicate submissions, cancellation
//! and shutdown are observed while a driver could still be borrowed.

use super::*;
use std::sync::mpsc;

fn task(number: u64) -> TaskId {
    TaskId::new(number).expect("task")
}

#[test]
fn a_panicking_callback_releases_the_driver_and_cannot_consume_another_worker() {
    let pool = Announcers::new().expect("start");
    let (send, receive) = mpsc::channel();
    let borrowed = Arc::new(());
    let driver = borrowed.clone();
    pool.enqueue(task(1), move |_, _| {
        let _borrow = driver;
        send.send(thread::current().id()).expect("started");
        panic!("provider failed");
    })
    .expect("first");
    let failed = receive.recv().expect("started");
    let worker = {
        let mut workers = pool.workers.lock().expect("workers");
        let index = workers
            .iter()
            .position(|x| x.thread().id() == failed)
            .expect("worker");
        workers.swap_remove(index)
    };
    assert!(worker.join().is_err());
    assert!(Arc::try_unwrap(borrowed).is_ok());
    pool.stop(task(1)).expect("released");
    assert_eq!(pool.enqueue(task(1), |_, _| 0), Err(ProfileError::Thread));
    let (send, ready) = mpsc::channel();
    pool.enqueue(task(2), move |_, _| {
        send.send(()).expect("continued");
        0
    })
    .expect("independent");
    ready.recv().expect("other task");
    pool.join().expect("remaining workers");
}

#[test]
fn four_busy_workers_leave_only_one_place_per_task_and_close_discards_the_queue() {
    assert_eq!(TASKS, usize::from(crate::Session::MAX_DOWNLOADS.get()));
    assert_eq!(crate::SESSIONS, crate::Session::MAX_DOWNLOADS);
    let pool = Announcers::new().expect("start");
    let (ready, started) = mpsc::channel();
    let mut release = Vec::new();
    for number in 1..=4 {
        let (send, wait) = mpsc::channel();
        release.push(send);
        let ready = ready.clone();
        pool.enqueue(task(number), move |cancel, _| {
            ready.send(()).expect("running");
            wait.recv().expect("release");
            assert!(cancel.load(Ordering::Acquire));
            0
        })
        .expect("submit");
    }
    drop(ready);
    for _ in 1..=4 {
        started.recv().expect("all workers busy");
    }
    assert_eq!(pool.idle(task(1)), Err(StoreFailure::Busy.into()));
    assert_eq!(pool.idle(task(5)), Ok(()));
    for number in 1..=8 {
        for _ in 0..3 {
            pool.enqueue(task(number), |_, _| panic!("unexpected announce"))
                .expect("coalesced or pending");
        }
    }
    assert_eq!(
        pool.enqueue(task(9), |_, _| 0),
        Err(StoreFailure::Busy.into())
    );
    assert_eq!(pool.idle(task(5)), Err(StoreFailure::Busy.into()));
    pool.stop(task(5)).expect("cancel pending");
    assert_eq!(pool.idle(task(5)), Ok(()));
    pool.enqueue(task(9), |_, _| panic!("queued after stop"))
        .expect("place available");
    pool.close();
    assert_eq!(pool.idle(task(5)), Err(ProfileError::Closed));
    assert_eq!(pool.enqueue(task(10), |_, _| 0), Err(ProfileError::Closed));
    for send in release {
        send.send(()).expect("release");
    }
    pool.join().expect("joined");
    pool.join().expect("already joined");
}

#[test]
fn stopping_one_announcer_returns_busy_until_its_driver_is_released() {
    let pool = Announcers::new().expect("start");
    let borrowed = Arc::new(());
    let driver = borrowed.clone();
    let (ready, started) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    pool.enqueue(task(1), move |cancel, _| {
        ready.send(()).expect("running");
        wait.recv().expect("release");
        assert!(cancel.load(Ordering::Acquire));
        drop(driver);
        0
    })
    .expect("first");
    started.recv().expect("running");
    assert_eq!(pool.stop(task(1)), Err(StoreFailure::Busy.into()));
    assert_eq!(Arc::strong_count(&borrowed), 2);
    let (send, received) = mpsc::channel();
    pool.enqueue(task(2), move |cancel, _| {
        send.send(cancel.load(Ordering::Acquire)).expect("ran");
        0
    })
    .expect("independent");
    assert!(!received.recv().expect("second worker"));
    release.send(()).expect("release");
    pool.join().expect("joined");
    pool.stop(task(1)).expect("driver released");
    assert!(Arc::try_unwrap(borrowed).is_ok());
}
