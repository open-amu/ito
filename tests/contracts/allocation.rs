//! Identity reservations belong to one principal and request until acceptance.

#[path = "allocation/limits.rs"]
mod limits;

use std::{collections::HashSet, sync::Barrier, thread};

use ito_contracts::{Database, Host, Totals};
use ito_ports::{
    acceptance::{AcceptanceStore, Admission, Assignment, Command, EngineService, Request},
    store::{CommitPlan, StoreFailure},
};

fn reserve(host: &Host, request: Request) -> Assignment {
    let Admission::Create {
        task, execution, ..
    } = host.store.prepare(request).expect("prepare fresh request")
    else {
        unreachable!("fixture must request a new creation");
    };
    Assignment {
        task,
        execution,
        session: host.session,
    }
}

fn proposal(request: Request, assignment: Assignment) -> CommitPlan {
    let Command::Create(create) = request.command else {
        unreachable!("fixture must request a new creation");
    };
    CommitPlan::create(create, assignment)
}

#[test]
fn concurrent_creates_with_distinct_outputs_all_succeed() {
    const CALLERS: u64 = 24;
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let service = &host.service;
    let gate = &Barrier::new(CALLERS as usize);
    thread::scope(|threads| {
        let workers: Vec<_> = (1..=CALLERS)
            .map(|id| {
                let request = client.create(id, 100 + id, 200 + id);
                threads.spawn(move || {
                    gate.wait();
                    let accepted = service
                        .submit(request.clone())
                        .expect("independent creation");
                    assert_eq!(accepted.request, request.command.id());
                    accepted.task
                })
            })
            .collect();
        let mut tasks = HashSet::new();
        for worker in workers {
            assert!(tasks.insert(worker.join().expect("caller")));
        }
    });
    assert_eq!(db.totals(), Totals::created(CALLERS));
}

#[test]
fn independent_plans_have_distinct_identities_before_any_commit() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let mut tasks = HashSet::new();
    let mut executions = HashSet::new();
    let mut prepared = Vec::new();
    for id in 1..=8 {
        let request = client.create(id, 100 + id, 200 + id);
        let assignment = reserve(&host, request.clone());
        assert!(tasks.insert(assignment.task));
        assert!(executions.insert(assignment.execution));
        prepared.push((request, assignment));
    }
    assert_eq!(db.totals(), Totals::default());
    for (request, assignment) in prepared.into_iter().rev() {
        let receipt = host
            .store
            .commit(request.clone(), proposal(request, assignment))
            .expect("accept in reverse order without replanning");
        assert_eq!(receipt.task, assignment.task);
        let task = host.snapshot(client.scope, receipt.task);
        assert_eq!(task.execution().id, assignment.execution);
    }
    assert_eq!(db.totals(), Totals::created(8));
}

#[test]
fn an_uncommitted_request_retains_its_reservation_across_restart() {
    let db = Database::temporary();
    let host = db.create();
    let request = host.client(1).create(10, 20, 30);
    let original = reserve(&host, request.clone());
    assert_eq!(reserve(&host, request.clone()), original);
    host.close();

    let host = db.reopen();
    assert_eq!(reserve(&host, request.clone()), original);
    let receipt = host
        .service
        .submit(request.clone())
        .expect("accept after restart");
    assert_eq!(receipt.task, original.task);
    assert_eq!(host.store.prepare(request), Ok(Admission::Replay(receipt)));
    let remaining: u64 = db
        .reader()
        .query_row("SELECT count(*) FROM identity_reservations", [], |row| {
            row.get(0)
        })
        .expect("read pending reservations");
    assert_eq!(remaining, 0);
}

#[test]
fn principals_sharing_a_request_number_cannot_consume_each_others_identities() {
    let db = Database::temporary();
    let host = db.create();
    let first = host.client(1).create(10, 20, 30);
    let second = host.client(2).create(10, 21, 31);
    let a = reserve(&host, first.clone());
    let b = reserve(&host, second.clone());
    assert_ne!(a.task, b.task);
    assert_ne!(a.execution, b.execution);
    // Every command field matches the second principal's request. Only the
    // assignment belongs to someone else.
    assert_eq!(
        host.store
            .commit(second.clone(), proposal(second.clone(), a)),
        Err(StoreFailure::InvalidPlan)
    );
    for (request, assignment) in [(second, b), (first, a)] {
        let accepted = host.service.submit(request).expect("own reservation");
        assert_eq!(accepted.task, assignment.task);
    }
    assert_eq!(db.totals(), Totals::created(2));
}

#[test]
fn an_exhausted_epoch_preserves_its_last_reservation_without_wrapping() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let changed = rusqlite::Connection::open(db.path())
        .expect("open fixture")
        .execute("UPDATE identity_sequence SET serial=?1", [u32::MAX - 1])
        .expect("leave a single serial");
    assert_eq!(changed, 1);
    let last = client.create(10, 20, 30);
    let overflow = client.create(11, 21, 31);
    let assignment = reserve(&host, last.clone());
    let final_id = (host.history.epoch.get() << 32) | u64::from(u32::MAX);
    assert_eq!(assignment.task.get(), final_id);
    assert_eq!(assignment.execution.get(), final_id);
    assert_eq!(
        host.store.prepare(overflow.clone()),
        Err(StoreFailure::OutOfRange)
    );
    assert_eq!(db.totals(), Totals::default());
    let accepted = host
        .service
        .submit(last.clone())
        .expect("use last reservation");
    assert_eq!(accepted.task, assignment.task);
    host.close();

    let host = db.reopen();
    assert_eq!(host.store.prepare(overflow), Err(StoreFailure::OutOfRange));
    assert_eq!(host.service.submit(last), Ok(accepted));
    assert_eq!(db.totals(), Totals::created(1));
}

#[test]
fn abandoned_reservations_expire_without_recycling_serials() {
    let db = Database::temporary();
    let host = db.create();
    let original = host.client(1).create(10, 20, 30);
    let abandoned = reserve(&host, original.clone());
    db.advance(10);
    assert_eq!(
        host.store.prepare(original),
        Err(StoreFailure::RequestExpired)
    );
    let second = host.client(2).create(11, 21, 31);
    let accepted = host.service.submit(second).expect("separate window");
    assert_ne!(accepted.task, abandoned.task);
    let pending: u64 = db
        .reader()
        .query_row("SELECT count(*) FROM identity_reservations", [], |r| {
            r.get(0)
        })
        .expect("pending count");
    assert_eq!(pending, 0);
}

#[test]
fn a_different_window_cannot_consume_an_existing_reservation() {
    let db = Database::temporary();
    let host = db.create();
    let owner = host.client(1);
    let first = owner.create(10, 20, 30);
    let assignment = reserve(&host, first.clone());
    let window = host
        .store
        .issue_window(owner.scope, std::num::NonZeroU32::MIN)
        .expect("second window");
    let second = Request {
        window,
        ..first.clone()
    };
    assert_eq!(
        host.store
            .commit(second.clone(), proposal(second, assignment)),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(
        host.service.submit(first).expect("original window").task,
        assignment.task
    );
}
