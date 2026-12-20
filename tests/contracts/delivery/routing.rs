//! Resolve a session once per owner, including when two epochs of the
//! same backend coexist. Never trust a registry to authenticate a result.

use std::{cell::RefCell, num::NonZeroU16};

use ito_domain::{Binding, InstanceEpoch};
use ito_ports::{
    control::{Action, ActionKind, ControlDriver, Outcome, Progress, Report},
    recovery::RecoveryDriver,
    session::{DriverResolver, DriverSession},
};
use ito_runtime::{RecoveryState, Service};

use super::*;

struct Backend(Session);

impl DriverSession for Backend {
    fn session(&self) -> Session {
        self.0
    }
}

impl CreateDriver for Backend {
    fn create(&self, attempt: CreateAttempt, _: Download) -> CreateEvidence {
        assert_eq!(self.0, attempt.execution.session);
        CreateEvidence::OutcomeUnknown(attempt)
    }

    fn inventory(&self, attempt: CreateAttempt) -> Result<CreateEvidence, InventoryRetry> {
        assert_eq!(self.0, attempt.execution.session);
        Ok(writer(attempt, self.0.epoch.get()))
    }
}

impl ControlDriver for Backend {
    fn control(&self, action: Action) -> Report {
        assert_eq!(self.0, action.binding.attempt.execution.session);
        assert_eq!(action.kind, ActionKind::Pause);
        Report {
            action,
            outcome: Outcome::Applied,
        }
    }

    fn inspect_control(&self, _: Action) -> Report {
        panic!("all pauses acknowledged")
    }
}

struct Registry {
    drivers: Vec<Backend>,
    lookups: RefCell<Vec<Session>>,
}

impl DriverResolver for Registry {
    type Driver = dyn RecoveryDriver;

    fn resolve(&self, session: Session) -> Option<&Self::Driver> {
        self.lookups.borrow_mut().push(session);
        let driver = self.drivers.iter().find(|d| d.session() == session)?;
        Some(driver)
    }
}

fn replacement(session: Session) -> Session {
    Session {
        epoch: InstanceEpoch::new(session.epoch.get() + 1).expect("next epoch"),
        ..session
    }
}

#[test]
fn each_recovery_row_pins_one_session_through_inventory_and_control() {
    let (_db, host, client, first) = setup();
    let newer = replacement(host.session);
    let second = Service::new(host.store.clone(), newer)
        .submit(client.create(2, 4, 5))
        .expect("second session")
        .task;
    let mut registry = Registry {
        drivers: vec![Backend(newer), Backend(host.session)],
        lookups: RefCell::default(),
    };
    for (id, request) in [(first, 3), (second, 4)] {
        host.delivery.dispatch(id, &registry).expect("lost reply");
        let version = host.snapshot(client.scope, id).control_version();
        host.service
            .submit(client.pause(request, id, version))
            .expect("pause");
    }
    assert_eq!(registry.lookups.take(), [host.session, newer]);
    registry.drivers.pop();
    let limit = NonZeroU16::new(2).expect("two owners");
    let page = host
        .recovery
        .recover_page(None, limit, &registry)
        .expect("one offline");
    assert_eq!(
        page[0].state,
        Ok(RecoveryState::DriverNotBuilt(host.session))
    );
    assert_eq!(page[1].state, Ok(RecoveryState::Retained));
    assert_eq!(registry.lookups.take(), [host.session, newer]);
    assert_eq!(host.delivery.pending(first).expect("not leased").len(), 1);
    assert!(host.snapshot(client.scope, second).writers().all_paused());

    registry.drivers.push(Backend(host.session));
    let page = host
        .recovery
        .recover_page(None, limit, &registry)
        .expect("both online");
    assert_eq!(registry.lookups.take(), [host.session, newer]);
    assert_eq!(page.len(), 2);
    for row in page {
        assert_eq!(row.state, Ok(RecoveryState::Retained));
        let task = host.snapshot(client.scope, row.task);
        assert!(task.writers().all_paused());
        assert_eq!(task.writers().len(), 1);
        assert!(
            host.delivery
                .pending(row.task)
                .expect("resolved")
                .is_empty()
        );
    }
}

// Simulate a registry keyed only by instance, ignoring the session epoch.
struct Misrouted(Backend);

impl DriverResolver for Misrouted {
    type Driver = Backend;

    fn resolve(&self, _: Session) -> Option<&Backend> {
        Some(&self.0)
    }
}

#[test]
fn a_lookup_returning_the_wrong_epoch_cannot_authorize_any_work() {
    let (db, host, client, id) = setup();
    let wrong = Misrouted(Backend(replacement(host.session)));
    let correct = Backend(host.session);
    let blocked = WorkerError::DriverNotBuilt(host.session);
    let before = db.totals();
    assert_eq!(host.delivery.dispatch(id, &wrong), Err(blocked));
    assert_eq!(db.totals(), before);
    let key = host
        .delivery
        .dispatch(id, &correct)
        .expect("original session");
    assert_eq!(host.delivery.inventory(key, &wrong), Err(blocked));
    assert_eq!(host.delivery.pending(id).expect("still due"), [key]);
    let row = host
        .recovery
        .recover_page(None, NonZeroU16::MIN, &wrong)
        .expect("blocked");
    assert_eq!(
        row[0].state,
        Ok(RecoveryState::DriverNotBuilt(host.session))
    );
    assert!(host.delivery.inventory(key, &correct).expect("bound"));
    let task = host.snapshot(client.scope, id);
    let binding: Binding = task.writers().bindings().next().expect("writer");
    host.service
        .submit(client.pause(2, id, task.control_version()))
        .expect("pause");
    assert_eq!(host.controls.drive(binding, &wrong), Err(blocked));
    assert_eq!(
        host.controls.drive(binding, &correct),
        Ok(Progress::Applied)
    );
    assert!(host.snapshot(client.scope, id).writers().all_paused());
}
