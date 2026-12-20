//! A removal and its stop stay deliverable under ordinary saturation.
//! Oversized stop evidence must fall back to inspection, never a resend.

use std::{cell::Cell, num::NonZeroU64};

use ito_contracts::{Client, Database, Host, Offline};
use ito_domain::{Binding, BindingId, Session};
use ito_ports::{
    acceptance::EngineService,
    control::{Action, ActionKind, Child, ControlDriver, Outcome, Progress, Report},
    delivery::CreateEvidence,
    session::DriverSession,
    store::StoreFailure,
};
use ito_runtime::{Controls, Service, ServiceError, WorkerError};

use super::{Capacity, scheduler};

struct Stop {
    session: Session,
    count: usize,
    extra: usize,
    sent: Cell<Option<Action>>,
}

impl DriverSession for Stop {
    fn session(&self) -> Session {
        self.session
    }
}

fn drained(action: Action, count: usize, extra: usize) -> Report {
    let mut children = Vec::with_capacity(count + extra);
    for number in 1..=count {
        let value = u64::try_from(number).expect("small inventory");
        children.push(Child {
            lifetime: BindingId::new(value).expect("lifetime"),
            native: NonZeroU64::new(value).expect("native"),
            stopped: true,
            closed: true,
            detached: true,
        });
    }
    Report {
        action,
        outcome: Outcome::Stopping(children),
    }
}

impl ControlDriver for Stop {
    fn control(&self, action: Action) -> Report {
        assert_eq!(action.kind, ActionKind::Stop);
        assert_eq!(self.sent.replace(Some(action)), None);
        drained(action, self.count, self.extra)
    }

    fn inspect_control(&self, action: Action) -> Report {
        assert_eq!(self.sent.get(), Some(action));
        drained(action, 1, self.extra)
    }
}

fn active(host: &Host, client: Client) -> Binding {
    let first = host
        .service
        .submit(client.create(1, 10, 20))
        .expect("create");
    let (sent, attempt) = host.dispatch(&host.snapshot(client.scope, first.task), 1);
    let binding = Binding {
        attempt,
        id: BindingId::new(9).expect("binding"),
    };
    host.observe(&sent, CreateEvidence::Bound(binding));
    binding
}

#[test]
fn the_last_slot_can_remove_then_stop_even_while_an_ordinary_response_is_held() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let binding = active(&host, client);
    let task = binding.attempt.execution.task;
    let control_version = host.snapshot(client.scope, task).control_version();
    let scheduler = scheduler(1, 4096, 2);
    let endpoint = Service::new(host.store.clone(), host.session, &scheduler);
    let held = endpoint
        .enqueue(client.create(2, 11, 21))
        .expect("pending")
        .run();
    let blocked = client.create(3, 12, 22);
    assert_eq!(
        endpoint.submit(blocked),
        Err(ServiceError::Storage(StoreFailure::Busy))
    );
    let removed = endpoint
        .enqueue(client.remove(4, task, control_version))
        .expect("reserve")
        .run();
    assert!(removed.result().is_ok());
    assert_eq!(db.stops(), [9]);
    let backend = Stop {
        session: host.session,
        count: scheduler.stop_child_limit(),
        extra: 1024,
        sent: Cell::new(None),
    };
    let worker = Controls::new(host.store.as_ref(), host.history, &backend, &scheduler);
    assert_eq!(
        worker.drive(binding),
        Err(WorkerError::Storage(StoreFailure::Busy))
    );
    assert_eq!(backend.sent.get(), None);
    drop(removed);
    assert_eq!(worker.drive(binding), Ok(Progress::Drained));
    assert!(backend.sent.get().is_some());
    assert!(held.result().is_ok());
    assert_eq!(scheduler.usage().expect("still held").messages, 1);
    drop(held);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn too_many_children_preserve_the_claim_until_inspection_even_with_spare_capacity() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let binding = active(&host, client);
    let task = binding.attempt.execution.task;
    let control_version = host.snapshot(client.scope, task).control_version();
    host.service
        .submit(client.remove(2, task, control_version))
        .expect("remove");
    let scheduler = scheduler(2, 4096, 1);
    let backend = Stop {
        session: host.session,
        count: scheduler.stop_child_limit() + 1,
        extra: 1024,
        sent: Cell::new(None),
    };
    let worker = Controls::new(host.store.as_ref(), host.history, &backend, &scheduler);
    assert_eq!(
        worker.drive(binding),
        Err(WorkerError::Storage(StoreFailure::Busy))
    );
    assert!(backend.sent.get().is_some());
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
    assert_eq!(host.recovery(&Offline).release(task), Ok(false));
    assert_eq!(db.totals().claims, 1);
    assert_eq!(worker.drive(binding), Ok(Progress::Drained));
    assert_eq!(host.recovery(&Offline).release(task), Ok(true));
    assert_eq!(db.totals().claims, 0);
}

#[test]
fn a_late_stop_uses_the_same_child_count_limit_as_dispatch_and_inspection() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let binding = active(&host, client);
    let task = binding.attempt.execution.task;
    let control_version = host.snapshot(client.scope, task).control_version();
    host.service
        .submit(client.remove(2, task, control_version))
        .expect("remove");
    let scheduler = scheduler(2, 4096, 1);
    let count = scheduler.stop_child_limit() + 1;
    let backend = Stop {
        session: host.session,
        count,
        extra: 0,
        sent: Cell::new(None),
    };
    let worker = Controls::new(host.store.as_ref(), host.history, &backend, &scheduler);
    let busy = Err(WorkerError::Storage(StoreFailure::Busy));
    assert_eq!(worker.drive(binding), busy);
    let action = backend.sent.get().expect("sent once");
    assert_eq!(worker.observe(drained(action, count, 0)), busy);
    assert_eq!(host.recovery(&Offline).release(task), Ok(false));
    assert_eq!(
        worker.observe(drained(action, 1, 1024)),
        Ok(Progress::Drained)
    );
    assert_eq!(host.recovery(&Offline).release(task), Ok(true));
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}
