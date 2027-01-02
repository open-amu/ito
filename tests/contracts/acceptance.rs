//! T01. Replaying a request returns the original acceptance, even if its target changed.

use std::{sync::Barrier, thread};

use ito_contracts::{Database, Totals};
use ito_domain::{Creation, Desired, DomainError};
use ito_engine::PlanError;
use ito_ports::{acceptance::EngineService, store::StoreFailure};
use ito_runtime::ServiceError::{Planning, Storage};

#[test]
fn concurrent_retries_share_a_single_operation_claim_and_event() {
    const CALLERS: usize = 8;
    let db = Database::temporary();
    let host = db.create();
    let request = host.client(1).create(10, 20, 30);
    let service = &host.service;
    let gate = Barrier::new(CALLERS);
    let replies = thread::scope(|threads| {
        let workers: Vec<_> = (0..CALLERS)
            .map(|_| {
                threads.spawn(|| {
                    gate.wait();
                    service
                        .submit(request.clone())
                        .expect("submit the same command")
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().expect("caller"))
            .collect::<Vec<_>>()
    });

    let first = replies[0];
    assert!(replies.iter().all(|&receipt| receipt == first));
    assert_eq!(first.request, request.command.id());
    assert_eq!(first.epoch, request.scope.epoch);
    assert_eq!(first.window, request.window);
    assert_eq!(first.control_version.get(), 1);
    assert_eq!(first.revision.get(), 1);
    assert_eq!(db.totals(), Totals::created(1));
    let (sequence, revision): (u64, u64) = db
        .reader()
        .query_row(
            "SELECT seq, revision FROM events WHERE task_id=?1",
            [first.task.get()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("persisted event");
    assert_eq!(
        (sequence, revision),
        (first.sequence.get(), first.revision.get())
    );
}

#[test]
fn only_the_original_parameters_can_reuse_a_key() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let request = client.create(10, 20, 30);
    let original = host
        .service
        .submit(request.clone())
        .expect("first acceptance");
    for changed in [
        client.create(10, 21, 30),
        client.create(10, 20, 31),
        client.remove(10, original.task, original.control_version),
    ] {
        assert_eq!(
            host.service.submit(changed),
            Err(Storage(StoreFailure::RequestConflict))
        );
    }
    assert_eq!(
        host.service.submit(client.create(11, 20, 30)),
        Err(Planning(PlanError::OutputOccupied))
    );
    assert_eq!(host.service.submit(request), Ok(original));
    assert_eq!(db.totals(), Totals::created(1));
}

#[test]
fn removal_supersedes_the_action_but_keeps_both_receipts() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let create = client.create(10, 20, 30);
    let first = host.service.submit(create.clone()).expect("new task");
    let remove = client.remove(11, first.task, first.control_version);
    let last = host
        .service
        .submit(remove.clone())
        .expect("remove before dispatch");
    assert_ne!(first.operation, last.operation);
    assert!(first.sequence < last.sequence);
    assert_eq!(last.task, first.task);
    assert_eq!(last.control_version.get(), 2);
    assert_eq!(last.revision.get(), 2);
    host.close();

    let host = db.reopen();
    let task = host.snapshot(client.scope, first.task);
    assert_eq!(task.desired(), Desired::Removed);
    assert_eq!(task.creation(), Creation::Superseded);
    assert_eq!(task.revision().get(), last.revision.get());
    assert_eq!(host.service.submit(remove), Ok(last));
    assert_eq!(host.service.submit(create), Ok(first));
    let changed = client.remove(11, first.task, last.control_version);
    assert_eq!(
        host.service.submit(changed),
        Err(Storage(StoreFailure::RequestConflict))
    );
    let stale = client.remove(12, first.task, first.control_version);
    assert_eq!(
        host.service.submit(stale),
        Err(Planning(PlanError::Domain(DomainError::VersionConflict {
            expected: first.control_version,
            actual: last.control_version
        })))
    );
    let state: String = db
        .reader()
        .query_row("SELECT state FROM outbox", [], |row| row.get(0))
        .expect("original outbox row");
    assert_eq!(state, "superseded");
    assert_eq!(
        db.totals(),
        Totals {
            operations: 2,
            receipts: 2,
            events: 2,
            ..Totals::created(1)
        }
    );
}
