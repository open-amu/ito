//! Resolve a session once per owner, including when two epochs of the
//! same backend coexist. Never trust a registry to authenticate a result.

use std::{
    cell::{Cell, RefCell},
    num::NonZeroU16,
};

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
    fn control(&self, action: Action, _: ito_ports::control::StopPageRequest) -> Report {
        assert_eq!(self.0, action.binding.attempt.execution.session);
        assert_eq!(action.kind, ActionKind::Pause);
        Report {
            action,
            outcome: Outcome::Applied,
        }
    }

    fn inspect_control(&self, _: Action, _: ito_ports::control::StopPageRequest) -> Report {
        panic!("all pauses acknowledged")
    }
}

struct Registry {
    offline: Cell<bool>,
    drivers: Vec<Backend>,
    lookups: RefCell<Vec<Session>>,
}

impl DriverResolver for Registry {
    type Driver = dyn RecoveryDriver;

    fn resolve(&self, session: Session) -> Option<&Self::Driver> {
        self.lookups.borrow_mut().push(session);
        if self.offline.get() {
            return None;
        }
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
fn a_reused_worker_checks_the_session_before_leasing_after_a_disconnect() {
    let (db, host, client, task) = setup();
    let registry = Registry {
        offline: Cell::new(false),
        drivers: vec![Backend(host.session)],
        lookups: RefCell::default(),
    };
    let routes: &dyn DriverResolver<Driver = dyn RecoveryDriver> = &registry;
    let delivery = host.delivery(routes);
    assert!(registry.lookups.borrow().is_empty());
    let attempt = delivery.dispatch(task).expect("lost reply");
    assert_eq!(registry.lookups.take(), [host.session]);
    let before = host.snapshot(client.scope, task);
    let totals = db.totals();

    registry.offline.set(true);
    assert_eq!(
        delivery.inventory(attempt),
        Err(WorkerError::DriverNotBuilt(host.session))
    );
    assert_eq!(delivery.pending(task), Ok(vec![attempt]));
    assert_eq!(registry.lookups.take(), [host.session]);
    assert_eq!(host.snapshot(client.scope, task), before);
    assert_eq!(db.totals(), totals);

    registry.offline.set(false);
    assert_eq!(delivery.inventory(attempt), Ok(true));
    assert_eq!(registry.lookups.take(), [host.session]);
    assert_eq!(delivery.pending(task), Ok(vec![]));
    assert_eq!(host.snapshot(client.scope, task).writers().len(), 1);
    assert_eq!(db.totals().events, totals.events + 1);
}

#[test]
fn each_recovery_row_pins_one_session_through_inventory_and_control() {
    let (_db, host, client, first) = setup();
    let newer = replacement(host.session);
    let second = Service::new(host.store.clone(), newer, &host.scheduler)
        .submit(client.create(2, 4, 5))
        .expect("second session")
        .task;
    let mut registry = Registry {
        offline: Cell::new(false),
        drivers: vec![Backend(newer), Backend(host.session)],
        lookups: RefCell::default(),
    };
    for (id, request) in [(first, 3), (second, 4)] {
        host.delivery(&registry).dispatch(id).expect("lost reply");
        let version = host.snapshot(client.scope, id).control_version();
        host.service
            .submit(client.pause(request, id, version))
            .expect("pause");
    }
    assert_eq!(registry.lookups.take(), [host.session, newer]);
    registry.drivers.pop();
    let limit = NonZeroU16::new(2).expect("two owners");
    let page = host
        .recovery(&registry)
        .recover_page(None, limit)
        .expect("one offline");
    assert_eq!(
        page[0].state,
        Ok(RecoveryState::DriverNotBuilt(host.session))
    );
    assert_eq!(page[1].state, Ok(RecoveryState::Retained));
    assert_eq!(registry.lookups.take(), [host.session, newer]);
    assert_eq!(
        host.delivery(&registry)
            .pending(first)
            .expect("not claimed")
            .len(),
        1
    );
    assert!(host.snapshot(client.scope, second).writers().all_paused());

    registry.drivers.push(Backend(host.session));
    let page = host
        .recovery(&registry)
        .recover_page(None, limit)
        .expect("both online");
    assert_eq!(registry.lookups.take(), [host.session, newer]);
    assert_eq!(page.len(), 2);
    for row in page {
        assert_eq!(row.state, Ok(RecoveryState::Retained));
        let task = host.snapshot(client.scope, row.task);
        assert!(task.writers().all_paused());
        assert_eq!(task.writers().len(), 1);
        assert!(
            host.delivery(&registry)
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
    assert_eq!(host.delivery(&wrong).dispatch(id), Err(blocked.clone()));
    assert_eq!(db.totals(), before);
    let key = host
        .delivery(&correct)
        .dispatch(id)
        .expect("original session");
    assert_eq!(host.delivery(&wrong).inventory(key), Err(blocked.clone()));
    assert_eq!(host.delivery(&wrong).pending(id).expect("still due"), [key]);
    let row = host
        .recovery(&wrong)
        .recover_page(None, NonZeroU16::MIN)
        .expect("blocked");
    assert_eq!(
        row[0].state,
        Ok(RecoveryState::DriverNotBuilt(host.session))
    );
    assert!(host.delivery(&correct).inventory(key).expect("bound"));
    let task = host.snapshot(client.scope, id);
    let binding: Binding = task.writers().bindings().next().expect("writer");
    host.service
        .submit(client.pause(2, id, task.control_version()))
        .expect("pause");
    assert_eq!(host.controls(&wrong).drive(binding), Err(blocked));
    assert_eq!(
        host.controls(&correct).drive(binding),
        Ok(Progress::Applied)
    );
    assert!(host.snapshot(client.scope, id).writers().all_paused());
}
