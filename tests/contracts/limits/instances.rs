//! Count calls by backend instance across sessions. Neither a full instance
//! nor a failed acquisition can consume another backend's capacity.

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[path = "instances/blocked.rs"]
mod blocked;

use std::{sync::mpsc, thread};

use ito_contracts::Database;
use ito_domain::{CreateAttempt, Download, InstanceEpoch, InstanceId, Session};
use ito_ports::{
    acceptance::EngineService,
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    session::DriverSession,
    store::StoreFailure,
};
use ito_runtime::{Delivery, Service, WorkerError, registration_session};

use super::{Capacity, scheduler};

struct Backend<F>(Session, F);

impl<F> DriverSession for Backend<F> {
    fn session(&self) -> Session {
        self.0
    }
}

impl<F: Fn(CreateAttempt) -> CreateEvidence> CreateDriver for Backend<F> {
    fn create(&self, attempt: CreateAttempt, _: Download) -> CreateEvidence {
        (self.1)(attempt)
    }

    fn inventory(&self, _: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        panic!("a blocked instance must not claim inventory")
    }
}

#[test]
fn a_blocked_single_thread_driver_does_not_block_intent_or_a_different_instance() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let scheduler = scheduler(8, 8192, 1);
    let tasks = Service::per_task(host.store.clone(), &scheduler);
    let first = tasks.submit(client.create(1, 10, 20)).expect("first");
    let session = host.snapshot(client.scope, first.task).execution().session;
    assert_eq!(session.instance.get(), first.task.get());
    let newer = Session {
        epoch: InstanceEpoch::new(7).expect("new session"),
        ..session
    };
    let endpoint = |session| Service::new(host.store.clone(), session, &scheduler);
    let second = endpoint(newer)
        .submit(client.create(2, 11, 21))
        .expect("same instance");
    let third = tasks.submit(client.create(3, 12, 22)).expect("independent");
    let other = host.snapshot(client.scope, third.task).execution().session;
    assert_eq!(
        other.instance,
        InstanceId::new(third.task.get()).expect("task instance")
    );
    assert_ne!(other.instance, session.instance);
    let untouched = host.snapshot(client.scope, second.task);
    let store = host.store.as_ref();
    let history = host.history;
    let same = Backend(newer, CreateEvidence::OutcomeUnknown);
    let another = Backend(other, CreateEvidence::OutcomeUnknown);
    let second_worker = Delivery::new(store, history, &same, &scheduler);
    let third_worker = Delivery::new(store, history, &another, &scheduler);
    thread::scope(|threads| {
        let (started, receive) = mpsc::sync_channel(1);
        let (release, wait) = mpsc::sync_channel(1);
        let shared = &scheduler;
        let blocked = threads.spawn(move || {
            let driver = Backend(session, |attempt| {
                started.send(attempt).expect("signal");
                let _ = wait.recv();
                CreateEvidence::OutcomeUnknown(attempt)
            });
            Delivery::new(store, history, &driver, shared).dispatch(first.task)
        });
        let attempt = receive.recv().expect("driver entered");
        let before = scheduler.usage().expect("one active call");
        assert_eq!(before.messages, 1);
        assert_eq!(
            second_worker.dispatch(second.task),
            Err(WorkerError::Storage(StoreFailure::Busy))
        );
        assert_eq!(scheduler.usage(), Ok(before));
        assert_eq!(host.snapshot(client.scope, second.task), untouched);
        third_worker
            .dispatch(third.task)
            .expect("different instance");
        endpoint(session)
            .submit(client.remove(4, first.task, first.control_version))
            .expect("intent");
        let original = Backend(session, CreateEvidence::OutcomeUnknown);
        let worker = Delivery::new(store, history, &original, &scheduler);
        assert_eq!(
            worker.inventory(attempt),
            Err(WorkerError::Storage(StoreFailure::Busy))
        );
        assert_eq!(worker.pending(first.task), Ok(vec![]));
        release.send(()).expect("release");
        assert_eq!(blocked.join().expect("join"), Ok(attempt));
        assert_eq!(worker.pending(first.task), Ok(vec![attempt]));
    });
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
    let next = second_worker.dispatch(second.task).expect("slot released");
    assert_eq!(next.number.get(), 1);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn ready_keeps_the_committed_session_and_successors_exceed_every_known_generation() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let request = client.create(1, 10, 20);
    let accepted = host.service.submit(request.clone()).expect("fixed session");
    let ready = host.snapshot(client.scope, accepted.task);
    let tasks = Service::per_task(host.store.clone(), &host.scheduler);
    assert_eq!(tasks.submit(request), Ok(accepted));
    let largest = InstanceEpoch::new(i64::MAX as u64);
    assert_eq!(
        registration_session(host.history, &ready, largest),
        Ok(host.session)
    );
    let (sent, _) = host.dispatch(&ready, 1);
    let floor = host.history.epoch.get() << 32;
    for (highest, expected) in [
        (None, floor + 1),
        (InstanceEpoch::new(floor + 4), floor + 5),
    ] {
        let next = registration_session(host.history, &sent, highest).expect("next");
        assert_eq!(next.instance, host.session.instance);
        assert_eq!(next.epoch.get(), expected);
    }
    assert_eq!(
        registration_session(host.history, &sent, largest),
        Err(StoreFailure::OutOfRange)
    );
    let high = Session {
        epoch: InstanceEpoch::new(floor + 10).expect("durable maximum"),
        ..host.session
    };
    let newer = Service::new(host.store.clone(), high, &host.scheduler)
        .submit(client.create(2, 11, 21))
        .expect("fixed session");
    let (sent, _) = host.dispatch(&host.snapshot(client.scope, newer.task), 1);
    let next = registration_session(host.history, &sent, None).expect("above durable");
    assert_eq!(next.epoch.get(), floor + 11);
    assert_eq!(next.instance, high.instance);
    assert_eq!(host.snapshot(client.scope, newer.task), sent);
}
