//! A live create reservation consumes a slot only until acceptance or expiry.

use std::{num::NonZeroU32, sync::Barrier, thread};

use ito_contracts::{Client, Database, Totals};
use ito_engine::PlanError;
use ito_ports::acceptance::{AcceptanceStore, Admission, EngineService};
use ito_ports::store::StoreFailure::{QuotaExceeded, StalePlan, Unavailable};
use ito_runtime::ServiceError::{Planning, Storage};

use super::{proposal, reserve};

fn allocation_state(db: &Database) -> (u64, u64) {
    db.reader()
        .query_row(
            "SELECT serial, (SELECT count(*) FROM identity_reservations) FROM identity_sequence",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("allocation state")
}

#[test]
fn occupied_outputs_never_consume_identities() {
    let db = Database::temporary();
    let host = db.create();
    host.service
        .submit(host.client(1).create(1, 20, 30))
        .expect("occupy output");
    let other = host.client(2);
    host.store
        .set_claim_limit(other.scope.principal, Some(1))
        .expect("one claim");
    for id in 1..=100 {
        assert_eq!(
            host.service.submit(other.create(id, 21, 30)),
            Err(Planning(PlanError::OutputOccupied))
        );
    }
    assert_eq!(allocation_state(&db), (1, 0));
    assert_eq!(db.totals(), Totals::created(1));
    host.service
        .submit(other.create(101, 21, 31))
        .expect("free output");
    assert_eq!(allocation_state(&db), (2, 0));
}

#[test]
fn windows_share_the_default_limit_and_expiry_frees_capacity_before_cleanup() {
    let db = Database::temporary();
    let host = db.create();
    let owner = host.client(1);
    for id in 1..=64 {
        reserve(&host, owner.create(id, id, id));
    }
    let new_window = host
        .store
        .issue_window(owner.scope, NonZeroU32::new(30).expect("longer window"))
        .expect("second window");
    let other_window = Client {
        window: new_window,
        ..owner
    };
    assert_eq!(
        host.store.prepare(other_window.create(65, 65, 65)),
        Err(QuotaExceeded)
    );
    assert_eq!(allocation_state(&db), (64, 64));
    host.store
        .set_reservation_limit(owner.scope.principal, Some(1))
        .expect("one live slot");
    db.advance(10);
    reserve(&host, other_window.create(65, 65, 65));
    let (serial, rows) = allocation_state(&db);
    assert_eq!(serial, 65);
    assert!(rows > 1, "expiry frees quota before cleanup finishes");
}

#[test]
fn lowering_the_limit_preserves_retry_commit_replay_and_removal() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let principal = client.scope.principal;
    let first = client.create(1, 11, 21);
    let later = client.create(2, 12, 22);
    let assignment = reserve(&host, first.clone());
    host.store
        .set_reservation_limit(principal, Some(0))
        .expect("pause new reservations");
    host.close();

    let host = db.reopen();
    assert_eq!(
        host.service.submit(later.clone()),
        Err(Storage(QuotaExceeded))
    );
    assert_eq!(reserve(&host, first.clone()), assignment);
    assert_eq!(allocation_state(&db), (1, 1));
    let accepted = host
        .store
        .commit(first.clone(), proposal(first.clone(), assignment))
        .expect("consume existing slot");
    assert_eq!(allocation_state(&db), (1, 0));
    assert_eq!(host.service.submit(first), Ok(accepted));
    host.service
        .submit(client.remove(3, accepted.task, accepted.control_version))
        .expect("remove at zero limit");
    assert_eq!(host.store.prepare(later.clone()), Err(QuotaExceeded));
    host.store
        .set_reservation_limit(principal, None)
        .expect("restore default");
    host.service.submit(later).expect("new reservation");
}

#[test]
fn concurrent_preparations_cannot_overdraw_one_principal_or_charge_another() {
    const CALLERS: usize = 24;
    let db = Database::temporary();
    let host = db.create();
    let owner = host.client(1);
    let other = host.client(2);
    let store = &host.store;
    store
        .set_reservation_limit(owner.scope.principal, Some(3))
        .expect("three slots");
    let barrier = &Barrier::new(CALLERS);
    let winners = thread::scope(|scope| {
        let workers: Vec<_> = (1..=CALLERS as u64)
            .map(|id| {
                let request = owner.create(id, id, id);
                scope.spawn(move || {
                    barrier.wait();
                    (request.clone(), store.prepare(request))
                })
            })
            .collect();
        workers
            .into_iter()
            .filter_map(|worker| {
                let (request, result) = worker.join().expect("caller");
                match result {
                    Ok(Admission::Create { task, .. }) => Some((request, task)),
                    Err(QuotaExceeded) => None,
                    unexpected => panic!("unexpected admission {unexpected:?}"),
                }
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(winners.len(), 3);
    assert_eq!(allocation_state(&db), (3, 3));
    assert_eq!(db.totals(), Totals::default());
    let fresh = owner.create(25, 25, 25);
    assert_eq!(store.prepare(fresh.clone()), Err(QuotaExceeded));
    let other_request = other.create(1, 40, 40);
    reserve(&host, other_request);
    let (chosen, task) = winners[0].clone();
    assert_eq!(
        host.service.submit(chosen).expect("accept at limit").task,
        task
    );
    reserve(&host, fresh);
    assert_eq!(allocation_state(&db), (5, 4));
}

#[test]
fn rolled_back_acceptance_keeps_its_slot_and_identity() {
    let db = Database::temporary();
    let host = db.create();
    let owner = host.client(1);
    host.store
        .set_reservation_limit(owner.scope.principal, Some(1))
        .expect("single slot");
    let request = owner.create(1, 11, 21);
    let next = owner.create(2, 12, 22);
    let original = reserve(&host, request.clone());
    let fixture = rusqlite::Connection::open(db.path()).expect("fault injection");
    fixture
        .execute_batch(
            "CREATE TRIGGER abort_event BEFORE INSERT ON events
             BEGIN SELECT RAISE(ABORT,'event fault'); END;",
        )
        .expect("inject");
    assert_eq!(
        host.service.submit(request.clone()),
        Err(Storage(Unavailable))
    );
    assert_eq!(db.totals(), Totals::default());
    assert_eq!(host.store.prepare(next.clone()), Err(QuotaExceeded));
    assert_eq!(allocation_state(&db), (1, 1));
    fixture
        .execute_batch("DROP TRIGGER abort_event")
        .expect("clear fault");
    let retry = host.service.submit(request).expect("retry after rollback");
    assert_eq!(retry.task, original.task);
    host.service.submit(next).expect("new slot after commit");
    assert_eq!(allocation_state(&db), (2, 0));
}

#[test]
fn claiming_an_output_retires_only_losing_reservations_in_the_same_commit() {
    let db = Database::temporary();
    let host = db.create();
    let owner = host.client(1);
    let contender = host.client(2);
    host.store
        .set_reservation_limit(contender.scope.principal, Some(2))
        .expect("two slots");
    let first = owner.create(1, 11, 21);
    let second = contender.create(1, 12, 21);
    let unrelated = contender.create(2, 13, 22);
    let winner = reserve(&host, first.clone());
    let loser = reserve(&host, second.clone());
    let other = reserve(&host, unrelated.clone());
    assert_eq!(allocation_state(&db), (3, 3));
    let fixture = rusqlite::Connection::open(db.path()).expect("fault injection");
    fixture
        .execute_batch(
            "CREATE TRIGGER abort_claim BEFORE INSERT ON events
             BEGIN SELECT RAISE(ABORT,'event fault'); END;",
        )
        .expect("inject");
    assert_eq!(
        host.store
            .commit(first.clone(), proposal(first.clone(), winner)),
        Err(Unavailable)
    );
    assert_eq!(allocation_state(&db), (3, 3));
    assert_eq!(reserve(&host, second.clone()), loser);
    fixture
        .execute_batch("DROP TRIGGER abort_claim")
        .expect("clear fault");

    host.store
        .commit(first.clone(), proposal(first, winner))
        .expect("winner");
    assert_eq!(allocation_state(&db), (3, 1));
    assert_eq!(
        host.store
            .commit(second.clone(), proposal(second.clone(), loser)),
        Err(StalePlan)
    );
    assert_eq!(
        host.service.submit(second),
        Err(Planning(PlanError::OutputOccupied))
    );
    assert_eq!(reserve(&host, unrelated), other);
    let replacement = reserve(&host, contender.create(3, 14, 23));
    assert_ne!(loser.task, replacement.task);
    assert_eq!(allocation_state(&db), (4, 2));
}
