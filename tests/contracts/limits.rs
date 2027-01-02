//! T10. Exercise the actual service and workers with a deliberately small
//! shared profile budget. A rejected request must leave no durable trace.

#[path = "limits/instances.rs"]
mod instances;
#[path = "limits/stops.rs"]
mod stops;

use ito_contracts::Database;
use ito_ports::{acceptance::EngineService, store::StoreFailure};
use ito_runtime::{
    Service, ServiceError,
    scheduler::{Capacity, Limits, Scheduler},
};

fn capacity(messages: usize, bytes: usize) -> Capacity {
    Capacity { messages, bytes }
}

fn scheduler(messages: usize, ordinary_bytes: usize, per_instance: usize) -> Scheduler {
    let limits = Limits::new(
        capacity(messages + 1, ordinary_bytes + 4096),
        capacity(1, 4096),
        per_instance,
    )
    .expect("valid bounded profile");
    Scheduler::new(limits)
}

#[test]
fn the_smaller_lane_limits_the_stop_inventory_until_the_per_action_ceiling() {
    let limit = |ordinary, reserve| {
        let limits = Limits::new(capacity(2, ordinary + reserve), capacity(1, reserve), 1)
            .expect("valid profile");
        Scheduler::new(limits).stop_child_limit()
    };
    let ceiling = Scheduler::default().stop_child_limit();
    assert_eq!(limit(8192, 8192), ceiling);
    assert_eq!(limit(16384, 16384), ceiling);
    assert!(limit(4096, 8192) < ceiling);
    assert_eq!(limit(4096, 8192), limit(8192, 4096));
    assert_eq!(limit(8192, 4096), limit(16384, 4096));
}

#[test]
fn the_ordinary_ceiling_and_reserve_must_both_fit_an_emergency_command() {
    let total = capacity(2, 4096);
    let reserve = capacity(1, 2048);
    for (total, reserve, calls) in [
        (total, total, 1),
        (total, capacity(1, 1), 1),
        (total, capacity(0, 2048), 1),
        (total, capacity(1, 4095), 1),
        (total, reserve, 0),
        (total, reserve, 33),
        (capacity(1025, 4096), reserve, 1),
        (capacity(2, usize::MAX), reserve, 1),
    ] {
        assert!(matches!(
            Limits::new(total, reserve, calls),
            Err(StoreFailure::OutOfRange)
        ));
    }
    assert!(Limits::new(total, reserve, 1).is_ok());
}

#[test]
fn queued_commands_and_unsent_success_and_error_replies_keep_their_slots() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let scheduler = scheduler(2, 4096, 1);
    let endpoint = Service::new(host.store.clone(), host.session, &scheduler);
    let first = client.create(1, 10, 20);
    let pending = endpoint.enqueue(first).expect("queued");
    let second = endpoint.enqueue(client.create(1, 11, 20)).expect("queued");
    let full = scheduler.usage().expect("usage");
    assert_eq!(full.messages, 2);
    assert_eq!(db.totals().receipts, 0);

    let success = pending.run();
    assert!(success.result().is_ok());
    let rejection = second.run();
    assert_eq!(
        rejection.result(),
        Err(ServiceError::Storage(StoreFailure::RequestConflict))
    );
    assert_eq!(scheduler.usage(), Ok(full));
    let totals = db.totals();
    let third = client.create(3, 13, 23);
    assert_eq!(
        endpoint.submit(third.clone()),
        Err(ServiceError::Storage(StoreFailure::Busy))
    );
    assert_eq!(db.totals(), totals);
    drop(rejection);
    let cancelled = endpoint
        .enqueue(third.clone())
        .expect("slot returned on disconnect");
    drop(cancelled);
    assert_eq!(db.totals(), totals);
    assert!(endpoint.submit(third).is_ok());
    drop(success);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn payload_bytes_can_run_out_before_slots_and_are_held_through_handoff() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let scheduler = scheduler(100, 1024, 1);
    let endpoint = Service::new(host.store.clone(), host.session, &scheduler);
    let first = client.create(1, 10, 20);
    let reply = endpoint.enqueue(first.clone()).expect("first slot").run();
    let receipt = reply.result().expect("create");
    let charge = scheduler.usage().expect("one response").bytes;
    let mut replies = vec![reply];
    for _ in 1..1024 / charge {
        replies.push(endpoint.enqueue(first.clone()).expect("replay slot").run());
    }
    assert!(replies.len() < 100);
    assert_eq!(
        scheduler.usage(),
        Ok(capacity(replies.len(), replies.len() * charge))
    );
    assert_eq!(
        endpoint.submit(first),
        Err(ServiceError::Storage(StoreFailure::Busy))
    );
    endpoint
        .submit(client.remove(2, receipt.task, receipt.control_version))
        .expect("reserved bytes");
    assert_eq!(db.totals().receipts, 2);
    drop(replies);
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn filling_the_reserve_first_does_not_reduce_the_ordinary_ceiling() {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let first = host
        .service
        .submit(client.create(1, 10, 20))
        .expect("initial");
    let scheduler = scheduler(1, 4096, 1);
    let endpoint = Service::new(host.store.clone(), host.session, &scheduler);
    let urgent = endpoint
        .enqueue(client.remove(2, first.task, first.control_version))
        .expect("removal");
    let ordinary = endpoint
        .enqueue(client.create(3, 11, 21))
        .expect("ordinary slot");
    assert_eq!(scheduler.usage().expect("charged").messages, 2);
    assert_eq!(
        endpoint.submit(client.create(4, 12, 22)),
        Err(ServiceError::Storage(StoreFailure::Busy))
    );
    assert!(urgent.run().result().is_ok());
    assert!(ordinary.run().result().is_ok());
    assert_eq!(scheduler.usage(), Ok(Capacity::default()));
}
