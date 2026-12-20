//! A transport outage or in-flight call is not an observation. Use the original
//! create identity throughout a durable, bounded sequence of lookup retries.

use std::{cell::Cell, num::NonZeroU16};

use ito_ports::{
    control::{Action, ControlDriver, Report},
    delivery::DeliveryStore,
    session::DriverSession,
    store::StoreFailure,
};
use ito_runtime::RecoveryState;

use super::*;

struct Backend {
    session: Session,
    creates: Cell<usize>,
    lookups: Cell<usize>,
    failure: Cell<Option<InventoryRetry>>,
}

impl Backend {
    fn new(session: Session) -> Self {
        Self {
            session,
            creates: Cell::new(0),
            lookups: Cell::new(0),
            failure: Cell::new(Some(InventoryRetry::Unavailable)),
        }
    }
}

impl DriverSession for Backend {
    fn session(&self) -> Session {
        self.session
    }
}

impl CreateDriver for Backend {
    fn create(&self, key: CreateAttempt, _: Download) -> CreateEvidence {
        assert_eq!(self.creates.replace(1), 0, "never redeliver the create");
        CreateEvidence::OutcomeUnknown(key)
    }

    fn inventory(&self, key: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        self.lookups.set(self.lookups.get() + 1);
        if let Some(failure) = self.failure.get() {
            return Err(failure);
        }
        Ok(writer(key, 9))
    }
}

impl ControlDriver for Backend {
    fn control(&self, _: Action, _: ito_ports::control::StopPageRequest) -> Report {
        panic!("no control requested")
    }
    fn inspect_control(&self, _: Action, _: ito_ports::control::StopPageRequest) -> Report {
        panic!("no outstanding effects")
    }
}

fn check_schedule(db: &Database, status: &str, observations: u64) {
    let actual: (String, bool, bool, u64) = db.reader().query_row(
        "SELECT status,claimed,deferred_at>0,(SELECT count(*) FROM evidence WHERE source='inventory')
         FROM inventories",
        [],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).expect("inventory schedule");
    assert_eq!(actual, (status.to_owned(), false, true, observations));
}

#[test]
fn transient_backend_failures_keep_the_original_attempt_pending_without_recording_evidence() {
    let (db, host, client, id) = setup();
    let backend = Backend::new(host.session);
    let key = host.delivery(&backend).dispatch(id).expect("lost reply");
    let task = host.snapshot(client.scope, id);
    let page = host
        .recovery(&backend)
        .recover_page(None, NonZeroU16::MIN)
        .expect("temporarily offline");
    assert_eq!(page[0].state, Ok(RecoveryState::Retained));
    check_schedule(&db, "pending", 0);
    assert_eq!(backend.lookups.get(), 1);
    host.close();

    let host = db.reopen();
    db.advance(4);
    assert!(
        host.delivery(&backend)
            .pending(id)
            .expect("cooldown")
            .is_empty()
    );
    assert!(
        !host
            .delivery(&backend)
            .inventory(key)
            .expect("no early ticket")
    );
    assert_eq!(backend.lookups.get(), 1);
    db.advance(1);
    assert_eq!(host.delivery(&backend).pending(id), Ok(vec![key]));
    backend.failure.set(Some(InventoryRetry::InFlight));
    assert!(
        !host
            .delivery(&backend)
            .inventory(key)
            .expect("still running")
    );
    check_schedule(&db, "pending", 0);
    assert_eq!(host.snapshot(client.scope, id), task);
    backend.failure.set(None);
    db.advance(5);
    host.recovery(&backend)
        .recover_page(None, NonZeroU16::MIN)
        .expect("available again");
    assert_eq!(backend.lookups.get(), 3);
    assert_eq!(backend.creates.get(), 1);
    assert!(
        matches!(host.snapshot(client.scope,id).creation(), Creation::Bound(n,_) if n==key.number)
    );
    assert!(
        host.delivery(&backend)
            .pending(id)
            .expect("complete")
            .is_empty()
    );
}

#[test]
fn a_stale_deferral_or_explicit_wakeup_cannot_take_another_workers_ticket() {
    let (db, host, _client, id) = setup();
    let driver = Backend::new(host.session);
    let key = host.delivery(&driver).dispatch(id).expect("lost reply");
    let take = || {
        host.store
            .claim_inventory(host.history, key)
            .expect("claim inventory")
            .expect("pending")
    };
    let first = take();
    host.store.defer(first).expect("temporary outage");
    check_schedule(&db, "pending", 0);
    host.delivery(&driver)
        .resume_inventory(key)
        .expect("driver reconnected");
    let second = take();
    let stale = Err(StoreFailure::StalePlan);
    assert_eq!(host.store.defer(first), stale);
    assert_eq!(host.store.resume(host.history, key), stale);
    host.store.suspend(second).expect("completed lookup");
    check_schedule(&db, "suspended", 1);
    host.delivery(&driver)
        .resume_inventory(key)
        .expect("new signal");
    let third = take();
    assert!(third.serial() > second.serial());
    host.store.relinquish(third).expect("returned");
    host.delivery(&driver)
        .observe(writer(key, 12))
        .expect("confirmed writer");
    assert_eq!(host.store.resume(host.history, key), stale);
    assert!(
        host.delivery(&driver)
            .pending(id)
            .expect("cancelled")
            .is_empty()
    );
}

#[test]
fn failed_deferral_releases_the_ticket_and_clock_rollback_does_not_strand_a_lookup() {
    let (db, host, _client, id) = setup();
    let driver = Backend::new(host.session);
    let key = host.delivery(&driver).dispatch(id).expect("lost reply");
    let injector = rusqlite::Connection::open(db.path()).expect("fault injection");
    injector
        .execute_batch(
            "CREATE TRIGGER no_cooldown BEFORE UPDATE ON inventories WHEN NEW.deferred_at>0
         BEGIN SELECT RAISE(ABORT, 'failed to defer'); END;",
        )
        .expect("inject");
    assert!(matches!(
        host.delivery(&driver).inventory(key),
        Err(WorkerError::Storage(_))
    ));
    assert_eq!(host.delivery(&driver).pending(id), Ok(vec![key]));
    injector
        .execute_batch("DROP TRIGGER no_cooldown")
        .expect("repair");
    assert!(!host.delivery(&driver).inventory(key).expect("backoff"));
    db.rewind(600);
    assert_eq!(host.delivery(&driver).pending(id), Ok(vec![key]));
    assert!(
        !host
            .delivery(&driver)
            .inventory(key)
            .expect("fresh cooldown")
    );
    assert!(
        host.delivery(&driver)
            .pending(id)
            .expect("cooldown")
            .is_empty()
    );
    assert_eq!(driver.lookups.get(), 3);
}

#[test]
fn a_completed_quarantine_investigation_does_not_spin_on_the_uncertain_retry_timer() {
    let (db, host, _client, id) = setup();
    let driver = Backend::new(host.session);
    let key = host.delivery(&driver).dispatch(id).expect("lost reply");
    host.delivery(&driver)
        .observe(writer(key, 9))
        .expect("bound");
    host.delivery(&driver)
        .observe(writer(key, 10))
        .expect("conflict");
    let ticket = host
        .store
        .claim_inventory(host.history, key)
        .expect("claim inventory")
        .expect("investigate");
    host.store.suspend(ticket).expect("completed investigation");
    check_schedule(&db, "suspended", 1);
    db.advance(3600);
    assert!(
        host.delivery(&driver)
            .pending(id)
            .expect("still suspended")
            .is_empty()
    );
    assert!(!host.delivery(&driver).inventory(key).expect("no lookup"));
    assert_eq!(driver.lookups.get(), 0);
}
