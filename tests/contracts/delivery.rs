//! Public delivery port contracts. No implementation-private connection is
//! shared with the worker. Tests can interleave commands at the driver boundary.

#[path = "delivery/inventory.rs"]
mod inventory;
#[path = "delivery/leases.rs"]
mod leases;
#[path = "delivery/notifications.rs"]
mod notifications;
#[path = "delivery/recovery.rs"]
mod recovery;
#[path = "delivery/retries.rs"]
mod retries;
#[path = "delivery/writers.rs"]
mod writers;

use std::sync::{
    Barrier,
    atomic::{AtomicUsize, Ordering},
};

use ito_contracts::{Client, Database, Host, writer};
use ito_domain::{CreateAttempt, Creation, Download, Session, TaskId};
use ito_ports::{
    acceptance::EngineService,
    driver::{CreateDriver, CreateEvidence, InventoryRetry},
};
use ito_runtime::{DeliveryError, Dispatcher};
use ito_sqlite::SqliteStore;

struct Driver<F> {
    session: Session,
    answer: F,
}

impl<F> ito_ports::driver::DriverSession for Driver<F> {
    fn session(&self) -> Session {
        self.session
    }
}

impl<F: Fn(CreateAttempt, bool) -> CreateEvidence> CreateDriver for Driver<F> {
    fn create(&self, attempt: CreateAttempt, _: Download) -> CreateEvidence {
        (self.answer)(attempt, false)
    }
    fn inventory(&self, attempt: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        Ok((self.answer)(attempt, true))
    }
}

fn setup() -> (Database, Host, Client, TaskId, Dispatcher<SqliteStore>) {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let id = host
        .service
        .submit(client.create(1, 2, 3))
        .expect("accepted")
        .task;
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    (db, host, client, id, dispatcher)
}

#[test]
fn competing_workers_get_exactly_one_call_and_do_not_block_removal() {
    let (db, host, client, id, dispatcher) = setup();
    let ready = host.snapshot(client.scope, id);
    let calls = AtomicUsize::new(0);
    let gate = Barrier::new(12);
    let driver = Driver {
        session: host.session,
        answer: |attempt: CreateAttempt, lookup: bool| {
            assert!(!lookup);
            assert_eq!(calls.fetch_add(1, Ordering::SeqCst), 0);
            let sent = host.snapshot(client.scope, id);
            assert_eq!(sent.creation(), Creation::Dispatching(attempt.number));
            host.service
                .submit(client.remove(2, id, ready.control_version()))
                .expect("remove during call");
            writer(attempt, 9)
        },
    };
    let results = std::thread::scope(|s| {
        let workers: Vec<_> = (0..12)
            .map(|_| {
                s.spawn(|| {
                    gate.wait();
                    dispatcher.dispatch(id, &driver)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().expect("worker"))
            .collect::<Vec<_>>()
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(db.stops(), vec![9]);
    assert_eq!(db.totals().events, 4);
    assert!(!dispatcher.release(id).expect("stop still pending"));
}

#[test]
fn an_unavailable_session_never_consumes_an_attempt_or_leases_an_inventory() {
    let (db, host, client, id, dispatcher) = setup();
    let mut session = host.session;
    session.epoch = ito_domain::InstanceEpoch::new(77).expect("replacement");
    let replacement = Driver {
        session,
        answer: |_, _| panic!("wrong driver"),
    };
    let before = host.snapshot(client.scope, id);
    let blocked = DeliveryError::DriverNotBuilt(host.session);
    assert_eq!(dispatcher.dispatch_available(id, None), Err(blocked));
    assert_eq!(dispatcher.dispatch(id, &replacement), Err(blocked));
    assert_eq!(host.snapshot(client.scope, id), before);
    let (_, attempt) = host.dispatch(&before, 1);
    host.close();
    let host = db.reopen();
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    assert_eq!(dispatcher.inventory(attempt, &replacement), Err(blocked));
    assert_eq!(
        dispatcher.pending(id).expect("retained work"),
        vec![attempt]
    );
    assert_eq!(db.totals().claims, 1);
}

#[test]
fn failure_to_commit_dispatch_never_reaches_the_driver() {
    let (db, host, client, id, dispatcher) = setup();
    let prior = host.snapshot(client.scope, id);
    rusqlite::Connection::open(db.path())
        .expect("inject")
        .execute_batch(
            "CREATE TRIGGER abort_dispatch BEFORE INSERT ON events WHEN NEW.kind='dispatch'
         BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .expect("install");
    let driver = Driver {
        session: host.session,
        answer: |_, _| panic!("no permission"),
    };
    assert!(matches!(
        dispatcher.dispatch(id, &driver),
        Err(DeliveryError::Storage(_))
    ));
    assert_eq!(host.snapshot(client.scope, id), prior);
    assert_eq!(db.totals().events, 1);
    let attempts: i64 = db
        .reader()
        .query_row("SELECT count(*) FROM attempts", [], |row| row.get(0))
        .expect("attempt count");
    assert_eq!(attempts, 0);
}

#[test]
fn a_failed_result_commit_schedules_inventory_without_sending_a_second_create() {
    let (db, host, client, id, dispatcher) = setup();
    let connection = rusqlite::Connection::open(db.path()).expect("inject");
    connection
        .execute_batch(
            "CREATE TRIGGER abort_binding BEFORE INSERT ON events WHEN NEW.kind='bound'
         BEGIN SELECT RAISE(ABORT, 'failed result'); END;",
        )
        .expect("install");
    let calls = AtomicUsize::new(0);
    let driver = Driver {
        session: host.session,
        answer: |a, lookup: bool| {
            if !lookup {
                calls.fetch_add(1, Ordering::SeqCst);
            }
            writer(a, 22)
        },
    };
    assert!(matches!(
        dispatcher.dispatch(id, &driver),
        Err(DeliveryError::Storage(_))
    ));
    let work = dispatcher.pending(id).expect("inventory");
    assert_eq!(work.len(), 1);
    assert_eq!(
        host.snapshot(client.scope, id).creation(),
        Creation::Uncertain(work[0].number)
    );
    connection
        .execute_batch("DROP TRIGGER abort_binding")
        .expect("clear fault");
    assert!(dispatcher.dispatch(id, &driver).is_err());
    assert!(dispatcher.inventory(work[0], &driver).expect("bind"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(matches!(
        host.snapshot(client.scope, id).creation(),
        Creation::Bound(..)
    ));
}
