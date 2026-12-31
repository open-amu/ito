//! Closing is always permitted. Only a live, selected tracker writer
//! may use the exact observed result to edit its next direct endpoint.

#[path = "proof/control.rs"]
mod control;

use super::*;
use ito_domain::BindingId;
use ito_engine::network::plan_session;
use ito_ports::{
    network::{NetworkSequence, ProxyEndpoint},
    shutdown::ShutdownDriver,
    store::StoreEpoch,
};

#[test]
fn a_close_sent_but_not_inspected_or_a_forged_or_fenced_receipt_cannot_replace_a_listener() {
    let t = tracked(pieces::metadata());
    t.confirm(&[file(2)]);
    let policy = configure(&t.host, CLOSED);
    let snapshot = t
        .host
        .store
        .session_snapshot(t.host.history, t.binding)
        .expect("current");
    let plan = plan_session(
        t.host.history,
        policy.policy(),
        &snapshot.facts,
        t.binding,
        NetworkContext {
            driver: Driver::tracker_capabilities()
                .intersect(t.driver.network_capabilities().expect("registration"))
                .intersect(t.driver.route_ceiling(CLOSED)),
            ..context()
        },
        &snapshot.status,
    )
    .expect("plan")
    .expect("first close");
    let close = &plan.next().action;
    assert_eq!(close.settings(), CLOSED);
    assert!(!close.needs_activation());
    t.host.store.commit_session(&plan).expect("one send");
    denied(&t, close);
    t.driver.apply_network(close);
    denied(&t, close);
    assert_eq!(inbound(&t.driver), NetworkCapabilities::NONE);
    assert_eq!(&step(&t, &policy, Ready(CLOSED)), close);

    let mut foreign = close.clone();
    foreign.history.epoch = StoreEpoch::new(t.host.history.epoch.get() - 1).expect("prior");
    let mut sibling = close.clone();
    sibling.binding.id = BindingId::new(t.binding.id.get() + 1).expect("foreign");
    let mut later = close.clone();
    later.sequence = NetworkSequence::new(close.sequence.get() + 1).expect("next");
    let mut other = close.clone();
    other.context.output_authorized = false;
    for forged in [foreign, sibling, later, other] {
        denied(&t, &forged);
        assert_eq!(inbound(&t.driver), NetworkCapabilities::NONE);
    }
    assert_eq!(t.driver.replace_listener(close, Some(listener())), Ok(()));
    t.driver.inhibit_network(t.binding);
    assert_eq!(
        t.driver.inspect_network(close),
        NetworkInspection::Fenced(close.clone())
    );
    denied(&t, close);
    t.driver.close().expect("close");
}

#[test]
fn a_closed_receipt_cannot_convert_a_transport_only_or_proxy_worker_to_a_listener() {
    let t = Trial::new(pieces::metadata(), 64);
    t.confirm(&[file(2)]);
    let proof = verify(
        &t.host,
        &t.driver,
        t.binding,
        &configure(&t.host, CLOSED),
        Ready(CLOSED),
    );
    denied(&t, &proof);
    observed(&t.driver, &proof, CLOSED);
    t.driver.close().expect("transport");

    let t = Trial::registered(pieces::metadata(), |host, task, bytes| {
        registered(host, task, bytes)
            .with_proxy(ProxyEndpoint::new(19080).expect("local endpoint"))
            .expect("pinned proxy")
    });
    t.confirm(&[file(2)]);
    let proof = withdraw(&t);
    denied(&t, &proof);
    assert_eq!(
        t.driver.route_ceiling(settings()),
        NetworkCapabilities::NONE
    );
    observed(&t.driver, &proof, CLOSED);
    t.driver.close().expect("proxy");
}

#[test]
fn a_missing_selection_pause_or_shutdown_blocks_replacement_even_on_confirmed_closure() {
    let t = tracked(pieces::metadata());
    let policy = configure(&t.host, settings());
    let unselected = step(&t, &policy, Deferred(NetworkHold::Selection));
    denied(&t, &unselected);
    let task = t.confirm(&[file(2)]);
    let id = task.execution().task;
    t.host
        .service
        .submit(t.client.pause(3, id, task.control_version()))
        .expect("pause");
    assert_eq!(t.drive(), Progress::Applied);
    assert!(t.settle().paused);
    let paused = step(&t, &policy, Ready(CLOSED));
    assert!(paused.sequence > unselected.sequence);
    denied(&t, &paused);
    t.host
        .service
        .submit(t.client.resume(4, id, t.snapshot().control_version()))
        .expect("resume");
    assert_eq!(t.drive(), Progress::Applied);
    assert!(!t.settle().paused);
    // Resuming does not revive a proof that belonged to the pause.
    denied(&t, &paused);
    wait(|| {
        t.driver
            .pause_for_shutdown(t.host.history, t.binding)
            .expect("shutdown")
            .then_some(())
    });
    let stopping = step(&t, &policy, Deferred(NetworkHold::Shutdown));
    assert!(stopping.sequence > paused.sequence);
    denied(&t, &stopping);
    observed(&t.driver, &stopping, CLOSED);
    assert_eq!(inbound(&t.driver), NetworkCapabilities::NONE);
    t.driver.close().expect("close");
}
