//! A missing driver reply must not strand one execution or block a page of unrelated work.

use super::*;
use ito_domain::{NonExecution, NonExecutionProof};
use ito_ports::control::{Action, ControlDriver, Report};
use ito_runtime::RecoveryState;
use std::num::NonZeroU16;

impl<F> ControlDriver for Driver<F> {
    fn control(&self, _: Action, _: ito_ports::control::StopPageRequest) -> Report {
        panic!("no writers to stop")
    }
    fn inspect_control(&self, _: Action, _: ito_ports::control::StopPageRequest) -> Report {
        panic!("no outstanding effects")
    }
}

#[test]
fn inconclusive_inventory_after_removal_becomes_eligible_on_a_later_recovery_pass() {
    let (db, host, client, id) = setup();
    let driver = Driver {
        session: host.session,
        answer: |key, _| CreateEvidence::OutcomeUnknown(key),
    };
    let attempt = host.delivery(&driver).dispatch(id).expect("lost reply");
    assert!(
        !host
            .delivery(&driver)
            .inventory(attempt)
            .expect("no progress")
    );
    let task = host.snapshot(client.scope, id);
    host.service
        .submit(client.remove(2, id, task.control_version()))
        .expect("remove");
    host.close();

    let host = db.reopen();
    let verified = Driver {
        session: host.session,
        answer: |key, lookup: bool| {
            assert!(lookup);
            assert_eq!(key, attempt);
            CreateEvidence::NotApplied(NonExecution {
                attempt: key,
                proof: NonExecutionProof::CompleteInventory,
            })
        },
    };
    db.advance(59);
    assert!(
        !host
            .delivery(&verified)
            .inventory(attempt)
            .expect("cooldown")
    );
    db.advance(1);
    let page = host
        .recovery(&verified)
        .recover_page(None, NonZeroU16::MIN)
        .expect("wake");
    assert_eq!(page[0].state, Ok(RecoveryState::Released));
    assert_eq!(db.totals().claims, 0);
}

#[test]
fn an_unmatched_result_cannot_discard_the_page_or_strand_the_next_task() {
    let (_db, host, client, id) = setup();
    let next = host
        .service
        .submit(client.create(2, 4, 5))
        .expect("next")
        .task;
    let (sent, attempt) = host.dispatch(&host.snapshot(client.scope, id), 1);
    host.observe(&sent, CreateEvidence::OutcomeUnknown(attempt));
    let driver = Driver {
        session: host.session,
        answer: |mut key: CreateAttempt, _| {
            key.execution.task = next;
            writer(key, 9)
        },
    };
    let page = host
        .recovery(&driver)
        .recover_page(None, NonZeroU16::new(2).expect("two tasks"))
        .expect("page");
    assert_eq!(page.len(), 2);
    assert_eq!(page[0].state, Err(vec![WorkerError::UnmatchedEvidence]));
    assert_eq!(page[1].state, Ok(RecoveryState::ReadyToCreate));
}

#[test]
fn a_wrong_reply_survives_failure_to_mark_the_original_create_uncertain() {
    let (db, host, _client, id) = setup();
    let driver = Driver {
        session: host.session,
        answer: |mut key: CreateAttempt, _| {
            key.number = ito_domain::Attempt::new(8).expect("unmatched");
            writer(key, 9)
        },
    };
    rusqlite::Connection::open(db.path())
        .expect("inject")
        .execute_batch(
            "CREATE TRIGGER abort_unknown BEFORE INSERT ON events WHEN NEW.kind='uncertain'
         BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .expect("install");
    assert!(matches!(
        host.delivery(&driver).dispatch(id),
        Err(WorkerError::Storage(_))
    ));
    let records: u64 = db
        .reader()
        .query_row(
            "SELECT count(*) FROM unmatched_creates WHERE attempt=8 AND detail=9",
            [],
            |row| row.get(0),
        )
        .expect("archive");
    assert_eq!(records, 1);
}

#[test]
fn a_failed_snapshot_keeps_its_cursor_and_page_enumeration_errors_remain_visible() {
    use ito_ports::store::StoreFailure;

    let (db, host, client, id) = setup();
    let next = host
        .service
        .submit(client.create(2, 4, 5))
        .expect("next")
        .task;
    rusqlite::Connection::open(db.path())
        .expect("inject")
        .execute(
            "UPDATE tasks SET revision=revision+1 WHERE task_id=?1",
            [id.get()],
        )
        .expect("inconsistent revision");
    let page = host
        .recovery(&Offline)
        .recover_page(None, NonZeroU16::MIN)
        .expect("bad first item");
    assert_eq!(page[0].task, id);
    assert_eq!(
        page[0].state,
        Err(vec![WorkerError::Storage(StoreFailure::Corrupt)])
    );
    let second = host
        .recovery(&Offline)
        .recover_page(Some(page[0].task), NonZeroU16::MIN)
        .expect("continued");
    assert_eq!(second[0].task, next);
    assert_eq!(
        second[0].state,
        Ok(RecoveryState::DriverNotBuilt(host.session))
    );
    let store = host.store.clone();
    let scheduler = host.scheduler.clone();
    let recovery = ito_runtime::Recovery::new(store.as_ref(), host.history, &Offline, &scheduler);
    host.close();
    assert_eq!(
        recovery.recover_page(None, NonZeroU16::MIN),
        Err(WorkerError::Storage(StoreFailure::Closed))
    );
}

#[test]
fn a_failed_archive_still_schedules_the_original_delivery_for_inspection() {
    let (db, host, client, id) = setup();
    let driver = Driver {
        session: host.session,
        answer: |mut key: CreateAttempt, _| {
            key.number = ito_domain::Attempt::new(8).expect("unmatched");
            writer(key, 9)
        },
    };
    rusqlite::Connection::open(db.path())
        .expect("inject")
        .execute_batch(
            "CREATE TRIGGER abort_archive BEFORE INSERT ON unmatched_creates
         BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .expect("install");
    assert!(matches!(
        host.delivery(&driver).dispatch(id),
        Err(WorkerError::Storage(_))
    ));
    let work = host.delivery(&driver).pending(id).expect("pending");
    assert_eq!(work.len(), 1);
    assert_eq!(
        host.snapshot(client.scope, id).creation(),
        Creation::Uncertain(work[0].number)
    );
}
