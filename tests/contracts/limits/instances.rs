//! Count calls by backend instance across sessions. Neither a full instance
//! nor a failed acquisition can consume another backend's capacity.

use std::{sync::mpsc, thread};

use ito_contracts::Database;
use ito_domain::{CreateAttempt, Download, InstanceEpoch, InstanceId, Session};
use ito_ports::{
    acceptance::EngineService,
    delivery::{CreateDriver, CreateEvidence, InventoryRetry},
    session::DriverSession,
    store::StoreFailure,
};
use ito_runtime::{Delivery, Service, WorkerError};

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
    let session = host.session;
    let newer = Session {
        epoch: InstanceEpoch::new(7).expect("new session"),
        ..session
    };
    let other = Session {
        instance: InstanceId::new(8).expect("other instance"),
        ..session
    };
    let endpoint = |session| Service::new(host.store.clone(), session, &scheduler);
    let first = endpoint(session)
        .submit(client.create(1, 10, 20))
        .expect("first");
    let second = endpoint(newer)
        .submit(client.create(2, 11, 21))
        .expect("same instance");
    let third = endpoint(other)
        .submit(client.create(3, 12, 22))
        .expect("independent");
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
