//! A native grant belongs to a single history and binding. A replay,
//! foreign sequence or local inhibition cannot unlock a newer allocation.

use super::*;
use ito_domain::BindingId;
use ito_ports::{network::NetworkSequence, store::StoreEpoch};

#[test]
fn a_foreign_binding_or_history_cannot_advance_the_session_or_consume_its_next_sequence() {
    let t = Trial::new(pieces::metadata(), 64);
    let limits = tcp(8, 65536, 8192);
    let policy = configure(&t.host, limits);
    let live = open(&t, &policy, limits);
    let mut other = live.clone();
    other.binding.id = BindingId::new(t.binding.id.get() + 1).expect("different writer");
    let mut older = live.clone();
    older.history.epoch = StoreEpoch::new(t.host.history.epoch.get() - 1).expect("old epoch");
    t.driver.inhibit_network(other.binding);
    for mut foreign in [other, older] {
        foreign.sequence = NetworkSequence::new(live.sequence.get() + 1).expect("next send");
        t.driver.apply_network(&foreign);
        assert_eq!(
            t.driver.inspect_network(&foreign),
            NetworkInspection::Pending
        );
        observed(&t.driver, &live, limits);
    }
    let closed = configure(&t.host, CLOSED);
    let revoked = verify(&t.host, &t.driver, t.binding, &closed, Ready(CLOSED));
    assert_eq!(revoked.sequence.get(), live.sequence.get() + 1);
    t.driver.apply_network(&live);
    assert!(matches!(
        t.driver.inspect_network(&live),
        NetworkInspection::Pending | NetworkInspection::Fenced(_)
    ));
    observed(&t.driver, &revoked, CLOSED);
    t.driver.close().expect("close");
}

#[test]
fn a_fence_survives_replay_and_requires_a_fresh_closed_preparation_before_regrant() {
    let t = Trial::new(pieces::metadata(), 64);
    let limits = tcp(8, 65536, 8192);
    let policy = configure(&t.host, limits);
    let live = open(&t, &policy, limits);
    t.driver.inhibit_network(t.binding);
    t.driver.inhibit_network(t.binding);
    let fenced = NetworkInspection::Fenced(live.clone());
    assert_eq!(t.driver.inspect_network(&live), fenced);
    t.driver.apply_network(&live);
    assert_eq!(t.driver.inspect_network(&live), fenced);

    let worker = t.host.network().with_drivers(&t.driver);
    let target = worker
        .prepare(&policy, t.binding)
        .expect("query the old send");
    assert_eq!(worker.drive(&target, context()), Ok(Pending(CLOSED)));
    let pending = t
        .host
        .store
        .network_status(t.host.history, t.binding)
        .expect("replacement")
        .latest
        .expect("new send");
    assert_eq!(pending.phase, NetworkPhase::Pending);
    assert!(pending.action.sequence > live.sequence);
    assert_eq!(pending.action.stage, NetworkStage::Prepare(CLOSED));
    let active = open(&t, &policy, limits);
    assert_eq!(
        active.stage,
        NetworkStage::Activate(pending.action.sequence)
    );
    t.driver.apply_network(&live);
    observed(&t.driver, &active, limits);
    assert_eq!(t.settle().network_bytes, 0);
    t.driver.close().expect("close");
}

#[test]
fn a_false_host_capability_report_cannot_activate_an_unsupported_native_feature() {
    let t = Trial::new(pieces::metadata(), 64);
    let requested = NetworkSettings::new(
        [OutboundTcp, Dht].into(),
        NetworkLimits::new(Some(8), Some(65536), Some(8192)).expect("finite limits"),
    )
    .expect("unsupported discovery");
    let policy = configure(&t.host, requested);
    let worker = t.host.network().with_drivers(&t.driver);
    let inflated = NetworkContext {
        driver: NetworkCapabilities::ALL,
        ..context()
    };
    let step = || {
        let target = worker.prepare(&policy, t.binding).expect("sample");
        worker.drive(&target, inflated).expect("transport response")
    };
    let prepared = wait(|| {
        let result = step();
        (!matches!(result, Pending(_))).then_some(result)
    });
    assert_eq!(prepared, Prepared(CLOSED));
    let first = committed(&t.host, t.binding);
    let allowed = tcp(8, 65536, 8192);
    assert_eq!(first.effective().settings(), allowed);
    assert_eq!(first.effective().denial(Dht), Some(NetworkDenial::Driver));
    observed(&t.driver, &first, CLOSED);
    assert_eq!(step(), Ready(allowed));
    let installed = committed(&t.host, t.binding);
    assert_eq!(installed.stage, NetworkStage::Activate(first.sequence));
    for _ in 0..3 {
        assert_eq!(step(), Ready(allowed));
        assert_eq!(committed(&t.host, t.binding), installed);
    }

    let closed = configure(&t.host, CLOSED);
    verify(&t.host, &t.driver, t.binding, &closed, Ready(CLOSED));
    assert_eq!(t.settle().network_bytes, 0);
    t.driver.close().expect("close");
}
