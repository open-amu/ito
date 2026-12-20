//! A page must preserve every outstanding inspection key for one owner.

use ito_contracts::Offline;
use std::{cell::Cell, num::NonZeroU16};

use super::{commit::abort_control_updates, *};
use ito_domain::{CreateAttempt, Download};
use ito_ports::{
    delivery::{CreateDriver, InventoryRetry},
    store::StoreFailure,
};
use ito_runtime::{RecoveryState, WorkerError};

#[test]
fn a_full_error_budget_returns_releases_and_a_resumable_cursor() {
    use ito_domain::TaskId;
    use ito_runtime::{
        Recovered, Recovery,
        scheduler::{Capacity, Limits, Scheduler},
    };

    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let create = |key| {
        host.service
            .submit(client.create(key, key + 10, key + 20))
            .expect("create")
    };
    let first = create(1);
    host.service
        .submit(client.remove(2, first.task, first.control_version))
        .expect("remove");
    let [second, third, fourth] = [3, 4, 5].map(|key| create(key).task);
    rusqlite::Connection::open(db.path())
        .expect("inject")
        .execute(
            "UPDATE tasks SET revision=revision+1 WHERE task_id>?1",
            [first.task.get()],
        )
        .expect("inconsistent revisions");
    let driver = Driver {
        session: host.session,
        answer: |_, _| panic!("no writer to control"),
    };
    // The page envelope fits, with exactly two extra error records.
    let limit = NonZeroU16::new(128).expect("page");
    let bytes = usize::from(limit.get()) * (size_of::<TaskId>() + size_of::<Recovered>())
        + 2 * size_of::<WorkerError>();
    let scheduler = Scheduler::new(
        Limits::new(
            Capacity { messages: 4, bytes },
            Capacity {
                messages: 1,
                bytes: 1024,
            },
            1,
        )
        .expect("limits"),
    );
    let recovery = Recovery::new(host.store.as_ref(), host.history, &driver, &scheduler);
    let page = recovery.recover_page(None, limit).expect("partial page");
    assert_eq!(page.len(), 3);
    assert_eq!(page[0].task, first.task);
    assert_eq!(page[0].state, Ok(RecoveryState::Released));
    assert_eq!(db.totals().claims, 3);
    let failed = Err(vec![WorkerError::Storage(StoreFailure::Corrupt)]);
    assert_eq!((page[1].task, page[2].task), (second, third));
    assert_eq!(page[1].state, failed);
    assert_eq!(page[2].state, failed);
    let next = recovery
        .recover_page(Some(page[2].task), limit)
        .expect("resume");
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].task, fourth);
    assert_eq!(next[0].state, failed);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}

impl<F> CreateDriver for Driver<F> {
    fn create(&self, _: CreateAttempt, _: Download) -> CreateEvidence {
        panic!("recovery cannot create a writer")
    }

    fn inventory(&self, attempt: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        Ok(CreateEvidence::OutcomeUnknown(attempt))
    }
}

#[test]
fn a_recovery_page_preserves_every_failed_stop_key_for_the_same_task() {
    let (db, host, client, first) = setup();
    let second = Binding {
        id: BindingId::new(10).expect("other writer"),
        ..first
    };
    host.delivery(&Offline)
        .observe(CreateEvidence::Bound(second))
        .expect("conflict");
    remove(&host, client, first);
    let injector = abort_control_updates(&db);
    let sent = Cell::new(0);
    let polls = Cell::new(0);
    let driver = Driver {
        session: host.session,
        answer: |action: Action, poll: bool| {
            let counter = if poll { &polls } else { &sent };
            counter.set(counter.get() + 1);
            let lifetime = action.binding.id.get();
            report(
                action,
                Outcome::stopping(vec![complete(lifetime + 100, lifetime)]),
            )
        },
    };
    let recover = || {
        host.recovery(&driver)
            .recover_page(None, NonZeroU16::MIN)
            .expect("page")
    };
    let page = recover();
    assert_eq!(page[0].task, first.attempt.execution.task);
    let errors = page[0].state.as_ref().expect_err("both updates failed");
    assert_eq!(errors.len(), 2);
    injector
        .execute_batch("DROP TRIGGER abort_control")
        .expect("repair");
    for (error, binding) in errors.iter().zip([first, second]) {
        let WorkerError::RetryInspection {
            action,
            cause: StoreFailure::Unavailable,
        } = *error
        else {
            panic!("expected an actionable inspection failure");
        };
        assert_eq!(action.binding, binding);
        host.controls(&Offline)
            .retry_inspection(action)
            .expect("restore lookup");
    }
    assert_eq!(recover()[0].state, Ok(RecoveryState::Frozen));
    assert_eq!((sent.get(), polls.get()), (2, 2));
    assert_eq!(
        count(
            &db,
            "SELECT count(*) FROM control_actions WHERE state='drained'"
        ),
        2
    );
    assert_eq!(db.totals().claims, 1);
}
