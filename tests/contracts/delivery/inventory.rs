//! Stale lookups may not authorize another writer or erase a late binding.

use super::*;
use ito_domain::{Desired, NonExecution, NonExecutionProof};
use ito_ports::{delivery::DeliveryStore, store::StoreFailure};

fn absent(attempt: CreateAttempt) -> CreateEvidence {
    CreateEvidence::NotApplied(NonExecution {
        attempt,
        proof: NonExecutionProof::CompleteInventory,
    })
}

#[test]
fn stale_absence_is_discarded_while_a_stale_writer_is_still_stopped() {
    for positive in [false, true] {
        let (db, host, client, id) = setup();
        let current = host.snapshot(client.scope, id);
        let (sent, attempt) = host.dispatch(&current, 1);
        host.observe(&sent, CreateEvidence::OutcomeUnknown(attempt));
        let driver = Driver {
            session: host.session,
            answer: |key, lookup: bool| {
                assert!(lookup);
                host.service
                    .submit(client.remove(2, id, current.control_version()))
                    .expect("remove");
                if positive {
                    writer(key, 8)
                } else {
                    absent(key)
                }
            },
        };
        let result = host.delivery(&driver).inventory(attempt);
        let removed = host.snapshot(client.scope, id);
        assert_eq!(removed.desired(), Desired::Removed);
        if positive {
            assert_eq!(result, Ok(true));
            assert_eq!(db.stops(), vec![8]);
            assert!(
                host.delivery(&driver)
                    .pending(id)
                    .expect("cancelled")
                    .is_empty()
            );
        } else {
            assert_eq!(result, Err(WorkerError::Storage(StoreFailure::StalePlan)));
            assert_eq!(removed.creation(), Creation::Uncertain(attempt.number));
            assert_eq!(
                host.delivery(&driver).pending(id).expect("fresh lookup"),
                vec![attempt]
            );
            let verified = Driver {
                session: host.session,
                answer: |a, _| absent(a),
            };
            assert!(
                host.delivery(&verified)
                    .inventory(attempt)
                    .expect("current ticket")
            );
            assert!(
                host.recovery(&Offline)
                    .release(id)
                    .expect("verified no writer")
            );
            assert_eq!(db.totals().claims, 0);
        }
    }
}

#[test]
fn absence_without_a_ticket_cannot_retire_an_outstanding_delivery() {
    let (db, host, client, id) = setup();
    let driver = Driver {
        session: host.session,
        answer: |key, _| absent(key),
    };
    assert_eq!(
        host.delivery(&driver).dispatch(id),
        Err(WorkerError::UnmatchedEvidence)
    );
    let attempt = host.delivery(&driver).pending(id).expect("pending")[0];
    assert_eq!(
        host.delivery(&driver).observe(absent(attempt)),
        Err(WorkerError::UnmatchedEvidence)
    );
    assert_eq!(
        host.snapshot(client.scope, id).creation(),
        Creation::Uncertain(attempt.number)
    );
    assert!(
        host.delivery(&driver)
            .inventory(attempt)
            .expect("proof with a ticket")
    );
    assert!(
        host.delivery(&driver)
            .observe(writer(attempt, 9))
            .expect("conflict")
    );
    assert!(host.snapshot(client.scope, id).is_frozen());
    assert!(host.delivery(&driver).dispatch(id).is_err());
    assert_eq!(db.totals().claims, 1);
}

#[test]
fn an_abandoned_ticket_is_reissued_but_a_real_no_progress_result_stays_suspended() {
    let (db, host, client, id) = setup();
    let driver = Driver {
        session: host.session,
        answer: |key, _| CreateEvidence::OutcomeUnknown(key),
    };
    let attempt = host.delivery(&driver).dispatch(id).expect("lost reply");
    let snapshot = host.snapshot(client.scope, id);
    let old = host
        .store
        .claim_inventory(host.history, attempt)
        .expect("claim inventory")
        .expect("pending");
    assert!(
        host.delivery(&driver)
            .pending(id)
            .expect("claimed")
            .is_empty()
    );
    host.close();
    let host = db.reopen();
    assert_eq!(
        host.delivery(&driver).pending(id).expect("recovered"),
        vec![attempt]
    );
    assert!(host.store.suspend_inventory(old).is_err());
    assert!(
        !host
            .delivery(&driver)
            .inventory(attempt)
            .expect("no progress")
    );
    host.close();
    let host = db.reopen();
    assert!(
        host.delivery(&driver)
            .pending(id)
            .expect("suspended")
            .is_empty()
    );
    assert_eq!(host.snapshot(client.scope, id), snapshot);
    assert!(
        host.delivery(&driver)
            .observe(writer(attempt, 7))
            .expect("live evidence")
    );
    assert!(
        !host
            .delivery(&driver)
            .observe(writer(attempt, 7))
            .expect("duplicate")
    );
}

#[test]
fn an_inventory_commit_failure_does_not_strand_the_claimed_lookup() {
    let (db, host, client, id) = setup();
    let driver = Driver {
        session: host.session,
        answer: |a, lookup: bool| {
            if lookup {
                writer(a, 77)
            } else {
                CreateEvidence::OutcomeUnknown(a)
            }
        },
    };
    let attempt = host.delivery(&driver).dispatch(id).expect("sent");
    let before = host.snapshot(client.scope, id);
    let connection = rusqlite::Connection::open(db.path()).expect("inject");
    connection
        .execute_batch(
            "CREATE TRIGGER fail_binding BEFORE INSERT ON events WHEN NEW.kind='bound'
         BEGIN SELECT RAISE(ABORT, 'binding failed'); END;",
        )
        .expect("install");
    assert!(matches!(
        host.delivery(&driver).inventory(attempt),
        Err(WorkerError::Storage(_))
    ));
    assert_eq!(host.snapshot(client.scope, id), before);
    assert_eq!(
        host.delivery(&driver).pending(id).expect("retry"),
        vec![attempt]
    );
    connection
        .execute_batch("DROP TRIGGER fail_binding")
        .expect("remove trigger");
    assert!(
        host.delivery(&driver)
            .inventory(attempt)
            .expect("retry lookup")
    );
    assert!(matches!(
        host.snapshot(client.scope, id).creation(),
        Creation::Bound(..)
    ));
}
