//! T11. Only a cooperative, fully drained host can certify a clean exit.
//! Observe every marker through an independent SQLite connection.

#[path = "restart/peer.rs"]
mod peer;

use std::{cell::RefCell, time::Duration};

use ito_contracts::{Database, Host};
use ito_domain::{Attempt, Creation, Desired};
use ito_ports::{
    acceptance::EngineService,
    shutdown::ShutdownParticipant,
    store::{History, StoreEpoch, StoreFailure},
};
use ito_runtime::{
    ServiceError,
    shutdown::{Shutdown, ShutdownState},
};

const DEADLINE: Duration = Duration::from_secs(5);

struct Sessions {
    calls: RefCell<Vec<&'static str>>,
    complete: Result<bool, StoreFailure>,
}

impl Sessions {
    fn new(complete: Result<bool, StoreFailure>) -> Self {
        Self {
            calls: RefCell::default(),
            complete,
        }
    }
}

impl ShutdownParticipant for Sessions {
    fn stop_reads(&self) -> Result<(), StoreFailure> {
        self.calls.borrow_mut().push("reads");
        Ok(())
    }

    fn pause_drivers(&self) -> Result<(), StoreFailure> {
        self.calls.borrow_mut().push("pause");
        Ok(())
    }

    fn finish(&self, remaining: Duration) -> Result<bool, StoreFailure> {
        assert!(!remaining.is_zero());
        self.calls.borrow_mut().push("files");
        self.complete
    }
}

fn marker(db: &Database) -> (bool, u64) {
    db.reader()
        .query_row(
            "SELECT clean,high_water FROM shutdown_marker WHERE singleton=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("durable shutdown marker")
}

fn close(host: &Host) {
    let sessions = Sessions::new(Ok(true));
    let mut shutdown = Shutdown::new(
        host.store.as_ref(),
        host.history,
        &host.scheduler,
        &sessions,
    );
    assert_eq!(shutdown.close(DEADLINE), Ok(ShutdownState::Clean));
    assert_eq!(shutdown.close(Duration::ZERO), Ok(ShutdownState::Clean));
    assert_eq!(*sessions.calls.borrow(), ["reads", "pause", "files"]);
}

#[test]
fn a_clean_close_seals_the_last_event_releases_ownership_and_preserves_run_intent() {
    let db = Database::temporary();
    let host = db.create();
    assert!(!host.store.previously_clean());
    assert_eq!(marker(&db), (false, 0));
    let client = host.client(1);
    let request = client.create(10, 20, 30);
    let first = host.service.submit(request.clone()).expect("initial");
    let expected = host.snapshot(client.scope, first.task);
    close(&host);
    assert_eq!(marker(&db), (true, 1));
    assert_eq!(
        host.service.submit(request.clone()),
        Err(ServiceError::Storage(StoreFailure::Closed))
    );
    let next = db.reopen();
    assert!(next.store.previously_clean());
    assert_eq!(marker(&db), (false, 1));
    assert_eq!(next.snapshot(client.scope, first.task), expected);
    assert_eq!(expected.desired(), Desired::Run);
    assert_eq!(next.service.submit(request), Ok(first));
    next.close();
    assert_eq!(marker(&db), (false, 1));
    assert!(!db.reopen().store.previously_clean());
}

#[test]
fn shutdown_has_dedicated_capacity_and_can_retry_after_a_slow_response_disconnects() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let first = host
        .service
        .submit(client.create(1, 10, 20))
        .expect("initial");
    let mut held = Vec::new();
    let ordinary = client.create(2, 11, 21);
    while let Ok(pending) = host.service.enqueue(ordinary.clone()) {
        held.push(pending);
    }
    assert_eq!(held.len(), 960);
    let remove = client.remove(3, first.task, first.control_version);
    while let Ok(pending) = host.service.enqueue(remove.clone()) {
        held.push(pending);
    }
    assert_eq!(held.len(), 1024);
    let reply = held.pop().expect("last queued removal").run();
    assert!(reply.result().is_ok());
    let sessions = Sessions::new(Ok(true));
    let mut shutdown = Shutdown::new(
        host.store.as_ref(),
        host.history,
        &host.scheduler,
        &sessions,
    );
    assert_eq!(shutdown.close(Duration::ZERO), Ok(ShutdownState::TimedOut));
    assert_eq!(*sessions.calls.borrow(), ["reads", "pause"]);
    assert_eq!(marker(&db), (false, 0));
    assert_eq!(db.totals().claims, 1);
    assert_eq!(
        host.service.submit(ordinary),
        Err(ServiceError::Storage(StoreFailure::Closed))
    );
    drop(held);
    assert_eq!(host.scheduler.usage().expect("response held").messages, 1);
    assert_eq!(shutdown.close(Duration::ZERO), Ok(ShutdownState::TimedOut));
    drop(reply);
    assert_eq!(shutdown.close(DEADLINE), Ok(ShutdownState::Clean));
    assert_eq!(marker(&db), (true, 2));
    assert_eq!(db.totals().tasks, 1);
}

#[test]
fn an_unclosed_handle_or_failed_checkpoint_keeps_the_last_claim_and_dirty_marker() {
    for incomplete in [Ok(false), Err(StoreFailure::Unavailable)] {
        let db = Database::temporary();
        let host = db.create();
        let client = host.client(1);
        let first = host
            .service
            .submit(client.create(10, 20, 30))
            .expect("create");
        let expected = host.snapshot(client.scope, first.task);
        let sessions = Sessions::new(incomplete);
        let mut shutdown = Shutdown::new(
            host.store.as_ref(),
            host.history,
            &host.scheduler,
            &sessions,
        );
        assert_eq!(
            shutdown.close(DEADLINE),
            incomplete.map(|_| ShutdownState::TimedOut)
        );
        assert_eq!(*sessions.calls.borrow(), ["reads", "pause", "files"]);
        assert_eq!(marker(&db), (false, 0));
        host.close();
        let next = db.reopen();
        assert!(!next.store.previously_clean());
        assert_eq!(next.snapshot(client.scope, first.task), expected);
        assert_eq!(db.totals().claims, 1);
    }
}

#[test]
fn an_obsolete_coordinator_cannot_freeze_the_active_host() {
    let db = Database::temporary();
    let host = db.create();
    let sessions = Sessions::new(Ok(true));
    let stale = History {
        epoch: StoreEpoch::new(8).expect("other epoch"),
        ..host.history
    };
    let mut shutdown = Shutdown::new(host.store.as_ref(), stale, &host.scheduler, &sessions);
    assert_eq!(shutdown.close(DEADLINE), Err(StoreFailure::WrongEpoch));
    assert!(sessions.calls.borrow().is_empty());
    let client = host.client(1);
    assert!(host.service.submit(client.create(10, 20, 30)).is_ok());
    close(&host);
}

#[test]
fn killing_a_previously_clean_host_mid_dispatch_requires_reconciliation_on_reopen() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let first = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("initial");
    close(&host);
    assert_eq!(marker(&db), (true, 1));

    let mut engine = peer::Peer::start("engine", &db.path());
    let _dispatch = engine.request(&format!(
        "{} {}",
        client.scope.authorization.get(),
        client.window.serial
    ));
    assert_eq!(marker(&db), (false, 1));
    engine.crash();

    let next = db.reopen_after_kill();
    assert!(!next.store.previously_clean());
    let recovered = next.snapshot(client.scope, first.task);
    assert_eq!(
        recovered.creation(),
        Creation::Uncertain(Attempt::new(1).expect("first attempt"))
    );
    assert_eq!(recovered.desired(), Desired::Run);
    assert_eq!(db.totals().claims, 1);
    close(&next);
    assert_eq!(marker(&db), (true, 3));
}

#[test]
fn a_driver_reply_after_a_timeout_is_committed_before_the_next_shutdown_attempt() {
    use ito_domain::{CreateAttempt, Download, Session};
    use ito_ports::{
        delivery::{CreateDriver, CreateEvidence, InventoryRetry},
        session::DriverSession,
    };
    use std::{sync::mpsc, thread};

    struct Blocked {
        session: Session,
        started: mpsc::SyncSender<CreateAttempt>,
        wait: mpsc::Receiver<()>,
    }
    impl DriverSession for Blocked {
        fn session(&self) -> Session {
            self.session
        }
    }
    impl CreateDriver for Blocked {
        fn create(&self, attempt: CreateAttempt, _: Download) -> CreateEvidence {
            self.started.send(attempt).expect("entered");
            let _ = self.wait.recv();
            ito_contracts::writer(attempt, 9)
        }
        fn inventory(&self, _: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
            panic!("the original call still owns its slot")
        }
    }

    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let first = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("create");
    let sessions = Sessions::new(Ok(true));
    let mut shutdown = Shutdown::new(
        host.store.as_ref(),
        host.history,
        &host.scheduler,
        &sessions,
    );
    thread::scope(|threads| {
        let (started, entered) = mpsc::sync_channel(1);
        let (resume, wait) = mpsc::sync_channel(1);
        let driver = Blocked {
            session: host.session,
            started,
            wait,
        };
        let borrowed = &host;
        let call = threads.spawn(move || borrowed.delivery(&driver).dispatch(first.task));
        let attempt = entered.recv().expect("in flight");
        host.service
            .submit(client.remove(11, first.task, first.control_version))
            .expect("remove");
        assert_eq!(shutdown.close(Duration::ZERO), Ok(ShutdownState::TimedOut));
        assert_eq!(*sessions.calls.borrow(), ["reads", "pause"]);
        assert_eq!(marker(&db), (false, 0));
        assert_eq!(db.totals().claims, 1);
        assert!(db.stops().is_empty());
        resume.send(()).expect("release driver");
        assert_eq!(call.join().expect("delivery"), Ok(attempt));
    });
    assert_eq!(db.stops(), [9]);
    assert_eq!(shutdown.close(DEADLINE), Ok(ShutdownState::Clean));
    assert_eq!(marker(&db), (true, 4));
    let next = db.reopen();
    let task = next.snapshot(client.scope, first.task);
    assert_eq!(task.desired(), Desired::Removed);
    assert_eq!(task.writers().len(), 1);
    assert_eq!(db.totals().claims, 1);
}

#[test]
fn losing_the_parent_pipe_drains_until_timeout_without_releasing_the_output() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let first = host
        .service
        .submit(client.create(10, 20, 30))
        .expect("initial");
    close(&host);
    let mut engine = peer::Peer::start("engine", &db.path());
    let _dispatch = engine.request(&format!(
        "{} {}",
        client.scope.authorization.get(),
        client.window.serial
    ));
    assert_eq!(engine.exchange(None), "dirty");
    assert_eq!(marker(&db), (false, 1));
    let next = db.reopen();
    assert!(!next.store.previously_clean());
    let recovered = next.snapshot(client.scope, first.task);
    assert_eq!(
        recovered.creation(),
        Creation::Uncertain(Attempt::new(1).expect("attempt"))
    );
    assert_eq!(recovered.desired(), Desired::Run);
    assert_eq!(db.totals().claims, 1);
}
