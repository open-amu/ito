//! Pause, withdrawal and registry errors must be checked on the sender's
//! actual call path, including after a driver re-enters the host.

use super::{driver::Driver, *};
use ito_domain::{InstanceEpoch, Session};
use ito_ports::{
    network::{NetworkAction, NetworkPhase, NetworkSessionStore},
    session::DriverResolver,
};
use ito_runtime::NetworkProgress::Ready;

// An incorrectly keyed host registry might match the instance only.
struct WrongSession<'a>(Driver<'a>);

impl<'a> DriverResolver for WrongSession<'a> {
    type Driver = Driver<'a>;

    fn resolve(&self, _: Session) -> Option<&Self::Driver> {
        Some(&self.0)
    }
}

#[test]
fn the_wrong_epoch_cannot_consume_a_send_or_inspect_an_existing_binding() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let policy = configure(&host, settings(8));
    let public = context(SourcePrivacy::Public);
    let incorrect = WrongSession(Driver::new(&host).serving(Session {
        epoch: InstanceEpoch::new(99).expect("different session"),
        ..host.session
    }));
    let worker = host.network().with_drivers(&incorrect);
    let rejected = Err(WorkerError::DriverNotBuilt(host.session));
    assert_eq!(driver::sample(&worker, &policy, binding, public), rejected);
    assert_eq!(host.store.network_origin(host.history, binding), Ok(None));
    let driver = Driver::new(&host);
    driver::prepare_closed(
        &host.network().with_drivers(&driver),
        &policy,
        binding,
        public,
    );
    assert_eq!(
        driver::sample(
            &host.network().with_drivers(&driver),
            &policy,
            binding,
            public
        ),
        Ok(Ready(settings(8)))
    );
    assert_eq!(driver::sample(&worker, &policy, binding, public), rejected);
    assert!(incorrect.0.actions().is_empty());
    assert!(incorrect.0.inspections().is_empty());
    assert!(incorrect.0.inhibitions().is_empty());
    assert_eq!(driver.actions().len(), 2);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}

#[test]
fn a_withdrawal_inside_activation_inhibits_the_old_action_and_requires_a_fresh_sequence() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let initial = configure(&host, settings(8));
    let public = context(SourcePrivacy::Public);
    let withdraw = |action: &NetworkAction| {
        assert_eq!(action.settings(), settings(8));
        configure(&host, NetworkSettings::CLOSED);
    };
    let initial_driver = Driver::new(&host);
    driver::prepare_closed(
        &host.network().with_drivers(&initial_driver),
        &initial,
        binding,
        public,
    );
    let driver = Driver::new(&host).during_send(&withdraw);
    let worker = host.network().with_drivers(&driver);
    assert_eq!(
        driver::sample(&worker, &initial, binding, public),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(driver.inhibitions(), [binding]);
    let pending = host
        .store
        .network_status(host.history, binding)
        .expect("discarded reply");
    assert_eq!(
        pending.published,
        Some(initial_driver.actions()[0].sequence)
    );
    assert_eq!(
        pending.latest.expect("lost authority").phase,
        NetworkPhase::Pending
    );
    let closed = host.network().policy().expect("withdrawal");
    let later = Driver::new(&host);
    let next = host.network().with_drivers(&later);
    assert_eq!(
        driver::sample(&next, &closed, binding, public),
        Ok(Ready(NetworkSettings::CLOSED))
    );
    let sends = later.actions();
    assert_eq!(driver.actions().len(), 1);
    assert_eq!(sends.len(), 1);
    assert!(sends[0].sequence > driver.actions()[0].sequence);
    assert_eq!(sends[0].effective().settings(), NetworkSettings::CLOSED);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}

#[test]
fn pause_followed_by_resume_during_apply_invalidates_the_send_despite_unchanged_policy_and_intent()
{
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let policy = configure(&host, settings(8));
    let client = host.client(1);
    let task_id = binding.attempt.execution.task;
    let original = host.snapshot(client.scope, task_id);
    let change_intent = |_: &NetworkAction| {
        host.service
            .submit(client.pause(2, task_id, original.control_version()))
            .expect("pause");
        let paused = host.snapshot(client.scope, task_id);
        host.service
            .submit(client.resume(3, task_id, paused.control_version()))
            .expect("resume");
    };
    let driver = Driver::new(&host).during_send(&change_intent);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    assert_eq!(
        driver::sample(&worker, &policy, binding, public),
        Err(StoreFailure::StalePlan.into())
    );
    let current = host.snapshot(client.scope, task_id);
    assert_eq!(original.desired(), current.desired());
    assert_ne!(original.control_version(), current.control_version());
    assert_eq!(driver.inhibitions(), [binding]);
    assert_eq!(driver.actions().len(), 1);
    let latest = Driver::new(&host);
    driver::prepare_closed(
        &host.network().with_drivers(&latest),
        &policy,
        binding,
        public,
    );
    assert_eq!(
        driver::sample(
            &host.network().with_drivers(&latest),
            &policy,
            binding,
            public
        ),
        Ok(Ready(settings(8)))
    );
    let sends = latest.actions();
    assert_eq!(sends.len(), 2);
    assert_eq!(sends[0].control_version, current.control_version());
    assert!(sends[0].sequence > driver.actions()[0].sequence);
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}

#[test]
fn a_late_sample_cannot_replace_a_newer_restriction_under_the_same_policy_and_user_intent() {
    let db = Database::temporary();
    let host = db.create();
    let binding = bind(&host);
    let policy = configure(&host, settings(8));
    let driver = Driver::new(&host);
    let worker = host.network().with_drivers(&driver);
    let public = context(SourcePrivacy::Public);
    driver::prepare_closed(&worker, &policy, binding, public);
    assert_eq!(
        driver::sample(&worker, &policy, binding, public),
        Ok(Ready(settings(8)))
    );
    let stale = worker
        .prepare(&policy, binding)
        .expect("original authority");
    let restricted = NetworkContext {
        user: [OutboundTcp].into(),
        ..public
    };
    assert_eq!(
        driver::sample(&worker, &policy, binding, restricted),
        Ok(Ready(tcp(8)))
    );
    let latest = host
        .store
        .network_status(host.history, binding)
        .expect("narrowed");
    assert!(latest.settled);

    assert_eq!(
        worker.drive(&stale, public),
        Err(StoreFailure::StalePlan.into())
    );
    assert_eq!(host.store.network_status(host.history, binding), Ok(latest));
    let sends = driver.actions();
    assert_eq!(sends.len(), 3);
    assert_eq!(
        driver.inspections(),
        [
            sends[0].clone(),
            sends[0].clone(),
            sends[1].clone(),
            sends[2].clone()
        ]
    );
    assert!(driver.inhibitions().is_empty());
    assert_eq!(host.scheduler.usage(), Ok(Capacity::default()));
    host.close();
}
