//! A page must preserve every outstanding inspection key for one owner.

use std::{cell::Cell, num::NonZeroU16};

use super::{commit::abort_control_updates, *};
use ito_domain::{CreateAttempt, Download};
use ito_ports::{
    driver::{CreateDriver, InventoryRetry},
    store::StoreFailure,
};
use ito_runtime::{
    DeliveryError, Dispatcher, lifecycle::retry_inspection, recovery::RecoveryState,
};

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
    let dispatcher = Dispatcher::new(host.store.clone(), host.history);
    dispatcher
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
                Outcome::Stopping(vec![complete(lifetime + 100, lifetime)]),
            )
        },
    };
    let recover = || {
        dispatcher
            .recover_page(None, NonZeroU16::MIN, |_| Some(&driver))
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
        let DeliveryError::RetryInspection {
            action,
            cause: StoreFailure::Unavailable,
        } = *error
        else {
            panic!("expected an actionable inspection failure");
        };
        assert_eq!(action.binding, binding);
        retry_inspection(host.store.as_ref(), host.history, action).expect("restore lookup");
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
