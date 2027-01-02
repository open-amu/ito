//! An ordinary dispatch cannot grant native file custody. A missing
//! refusal still holds the claim until the exact answer arrives.

use super::*;
use ito_domain::{DomainError, RejectionCode};
use ito_engine::PlanError;
use ito_ports::{
    acceptance::{AcceptanceStore, Admission, Assignment},
    delivery::CreateDriver,
    store::CommitPlan,
};
use ito_runtime::{ServiceError, WorkerError};

fn reservations(db: &Database) -> u64 {
    db.reader()
        .query_row("SELECT count(*) FROM identity_reservations", [], |row| {
            row.get(0)
        })
        .expect("uncommitted reservations")
}

#[test]
fn a_lost_native_refusal_keeps_the_claim_and_an_unrelated_reservation_across_a_killed_host() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let request = client.create(10, 20, 30);
    let Admission::Create {
        task, execution, ..
    } = host.store.prepare(request.clone()).expect("reserve")
    else {
        panic!("expected new command")
    };
    let Command::Create(create) = request.command else {
        panic!("expected create")
    };
    let plan = CommitPlan::create(
        create,
        Assignment {
            task,
            execution,
            session: host.session,
        },
    );
    let driver = register(&host, plan.next(), &pieces::metadata(), 64);
    host.close();

    let mut child = peer::Peer::start("engine", &db.path().canonicalize().expect("database"));
    let command = child.request(&format!(
        "{} {}",
        client.scope.authorization.get(),
        client.window.serial
    ));
    let durable: u64 = db
        .reader()
        .query_row(
            "SELECT last_attempt FROM outbox WHERE kind='create' AND state='dispatching'",
            [],
            |row| row.get(0),
        )
        .expect("durable dispatch");
    let attempt = CreateAttempt {
        execution: plan.next().execution(),
        number: Attempt::new(durable).expect("committed attempt"),
    };
    assert_eq!(command, fake::create(attempt, create.download));
    let evidence = driver.create(attempt, create.download);
    let CreateEvidence::Rejected(refusal) = evidence else {
        panic!("unmanaged dispatch must not bind")
    };
    assert_eq!(refusal.attempt, attempt);
    assert_eq!(
        refusal.reason,
        RejectionCode::new(1).expect("native refusal")
    );
    assert_eq!(child.request("remove"), "removed 3");
    let reservation = child.request("reserve");
    assert_eq!(reservations(&db), 1);
    child.crash();

    let host = db.reopen_after_kill();
    let lost = host.snapshot(client.scope, task);
    assert_eq!(lost.creation(), Creation::Uncertain(attempt.number));
    assert_eq!(lost.desired(), Desired::Removed);
    assert_eq!(lost.revision().get(), 4);
    let before = db.totals();
    assert_eq!((before.claims, before.receipts, before.events), (1, 2, 4));
    let created = host
        .service
        .receipt(client.scope, request.command.id())
        .expect("lookup")
        .expect("receipt");
    assert_eq!((created.task, created.sequence.get()), (task, 1));
    assert_eq!(host.service.submit(request), Ok(created));
    assert_eq!(
        host.service.submit(client.create(10, 21, 30)),
        Err(ServiceError::Storage(StoreFailure::RequestConflict))
    );
    let remove = client.remove(11, task, created.control_version);
    let removed = host
        .service
        .receipt(client.scope, remove.command.id())
        .expect("lookup")
        .expect("receipt");
    assert_eq!(host.service.submit(remove), Ok(removed));
    let delivery = host.delivery(&driver);
    assert_eq!(delivery.pending(task), Ok(vec![attempt]));
    assert_eq!(delivery.inventory(attempt), Ok(false));
    assert_eq!(
        delivery.dispatch(task),
        Err(WorkerError::Planning(PlanError::Domain(
            DomainError::NotReady
        )))
    );
    assert_eq!(host.recovery(&driver).release(task), Ok(false));
    assert_eq!(host.snapshot(client.scope, task), lost);
    assert_eq!(db.totals(), before);

    let other = client.create(12, 21, 31);
    assert_eq!(reservations(&db), 1);
    assert_eq!(
        host.service.receipt(client.scope, other.command.id()),
        Ok(None)
    );
    let Admission::Create {
        task: next,
        execution: assigned,
        ..
    } = host.store.prepare(other.clone()).expect("same reservation")
    else {
        panic!("reservation did not survive")
    };
    assert_eq!(
        reservation,
        format!("reserved {} {}", next.get(), assigned.get())
    );
    let accepted = host.service.submit(other).expect("consume reservation");
    assert_eq!(accepted.task, next);
    assert_eq!(host.snapshot(client.scope, next).execution().id, assigned);
    assert_eq!(reservations(&db), 0);
    assert_eq!(db.totals().claims, 2);

    assert_eq!(delivery.observe(evidence), Ok(true));
    assert_eq!(delivery.observe(evidence), Ok(false));
    let rejected = host.snapshot(client.scope, task);
    assert_eq!(
        rejected.creation(),
        Creation::Rejected(attempt.number, refusal.reason)
    );
    assert!(rejected.writers().is_empty());
    assert_eq!(delivery.pending(task), Ok(vec![]));
    let recovery = host.recovery(&driver);
    let first = recovery
        .recover_page(None, NonZeroU16::MIN)
        .expect("first page");
    assert_eq!(
        first,
        [Recovered {
            task,
            state: Ok(RecoveryState::Released)
        }]
    );
    let second = recovery
        .recover_page(Some(first[0].task), NonZeroU16::MIN)
        .expect("next page");
    assert_eq!(
        second,
        [Recovered {
            task: next,
            state: Ok(RecoveryState::ReadyToCreate)
        }]
    );
    assert_eq!(
        recovery.recover_page(Some(next), NonZeroU16::MIN),
        Ok(vec![])
    );
    assert!(host.snapshot(client.scope, task).is_released());
    assert_eq!(
        host.snapshot(client.scope, next).creation(),
        Creation::Ready
    );
    assert_eq!(db.totals().claims, 1);
    assert!(db.stops().is_empty());
    assert_eq!(db.totals().events, before.events + 3);
    assert_eq!(host.snapshot(client.scope, task).revision().get(), 6);
    driver.close().expect("no writer");
    host.close();
}
