//! A transport budget never grants a peer. Check the managed session's
//! physical readback against the independently committed action on every turn.

#[path = "network/authority.rs"]
mod authority;
#[path = "network/availability.rs"]
mod availability;
#[path = "network/group.rs"]
mod group;
#[path = "network/interruption.rs"]
mod interruption;
#[path = "network/private.rs"]
mod private;
#[path = "network/restart.rs"]
mod restart;
#[path = "network/trackers.rs"]
mod trackers;

use super::*;
use ito_domain::{
    NetworkCapabilities,
    NetworkCapability::{Dht, Listen, OutboundTcp, WebSeed},
    NetworkContext, NetworkDenial, NetworkLimits, NetworkSettings, SourcePrivacy,
};
use ito_ports::network::{
    NetworkAction, NetworkDriver, NetworkHold, NetworkInspection, NetworkPhase, NetworkReadback,
    NetworkSessionStore, NetworkStage,
};
use ito_runtime::{
    NetworkProgress::{self, Deferred, Pending, Prepared, Ready, Restricted},
    NetworkSnapshot,
};

const CLOSED: NetworkSettings = NetworkSettings::CLOSED;
type Driver = Libtorrent<WriteHandle>;

fn context() -> NetworkContext {
    NetworkContext {
        build: NetworkCapabilities::ALL,
        driver: Driver::transport_capabilities(),
        probe: NetworkCapabilities::ALL,
        user: NetworkCapabilities::ALL,
        source: NetworkCapabilities::ALL,
        privacy: SourcePrivacy::Public,
        output_authorized: true,
    }
}

fn tcp(connections: u32, download: u32, upload: u32) -> NetworkSettings {
    NetworkSettings::new(
        [OutboundTcp].into(),
        NetworkLimits::new(Some(connections), Some(download), Some(upload))
            .expect("positive limits"),
    )
    .expect("tcp allocation")
}

fn configure(host: &Host, requested: NetworkSettings) -> NetworkSnapshot {
    let worker = host.network();
    let prior = worker.policy().expect("load policy");
    worker
        .configure(&prior, requested, Default::default())
        .expect("configuration")
}

fn committed(host: &Host, binding: Binding) -> NetworkAction {
    let status = host
        .store
        .network_status(host.history, binding)
        .expect("committed status");
    let record = status.latest.expect("issued");
    assert_eq!(record.phase, NetworkPhase::Confirmed);
    record.action
}

fn observed(driver: &Driver, action: &NetworkAction, expected: NetworkSettings) -> NetworkReadback {
    assert_eq!(action.settings(), expected);
    let reply = wait(|| match driver.inspect_network(action) {
        NetworkInspection::Pending => None,
        NetworkInspection::Fenced(_) => panic!("live route was fenced"),
        NetworkInspection::Inconsistent => panic!("physical transport could not be verified"),
        NetworkInspection::Observed(reply) => Some(reply),
    });
    assert!(reply.matches(action));
    assert_eq!(reply.actual, expected);
    assert_eq!(reply.connections, Default::default());
    assert!(!reply.listening && !reply.port_mapping && !reply.dht_authorized);
    reply
}

fn verify(
    host: &Host,
    driver: &Driver,
    binding: Binding,
    policy: &NetworkSnapshot,
    expected: NetworkProgress,
) -> NetworkAction {
    let worker = host.network().with_drivers(driver);
    let step = wait(|| {
        let target = worker.prepare(policy, binding).expect("current authority");
        let progress = worker
            .drive(&target, context())
            .expect("observe live transport");
        (!matches!(progress, Pending(_))).then_some(progress)
    });
    assert_eq!(step, expected);
    let action = committed(host, binding);
    observed(driver, &action, expected.settings());
    action
}

fn open(t: &Trial, policy: &NetworkSnapshot, expected: NetworkSettings) -> NetworkAction {
    let first = verify(&t.host, &t.driver, t.binding, policy, Prepared(CLOSED));
    assert_eq!(first.stage, NetworkStage::Prepare(CLOSED));
    let active = verify(&t.host, &t.driver, t.binding, policy, Ready(expected));
    assert_eq!(active.stage, NetworkStage::Activate(first.sequence));
    assert!(active.sequence > first.sequence);
    active
}

#[test]
fn the_driver_applies_only_approved_tcp_limits_and_withdraws_without_acquiring_a_peer() {
    assert_eq!(Driver::transport_capabilities(), [OutboundTcp].into());
    let t = Trial::new(pieces::metadata(), 64);
    let cap = NetworkLimits::MAX_SESSION_CONNECTIONS;
    let requested = NetworkSettings::new(
        [OutboundTcp, Dht, Listen, WebSeed].into(),
        NetworkLimits::new(Some(cap + 1), Some(65536), Some(8192))
            .expect("wider than the native receiver"),
    )
    .expect("requested policy");
    let policy = configure(&t.host, requested);
    let active = open(
        &t,
        &policy,
        tcp(ito_domain::TaskLimits::DEFAULT_CONNECTIONS, 65536, 8192),
    );
    for capability in [Dht, Listen, WebSeed] {
        assert_eq!(
            active.effective().denial(capability),
            Some(NetworkDenial::Driver)
        );
    }
    let lower = tcp(4, 32768, 4096);
    let narrow = configure(&t.host, lower);
    let limited = verify(&t.host, &t.driver, t.binding, &narrow, Ready(lower));
    assert_eq!(limited.stage, NetworkStage::Prepare(lower));
    assert!(limited.sequence > active.sequence);
    let closed = configure(&t.host, CLOSED);
    let revoked = verify(&t.host, &t.driver, t.binding, &closed, Ready(CLOSED));
    assert_eq!(revoked.stage, NetworkStage::Prepare(CLOSED));
    assert!(revoked.sequence > limited.sequence);
    assert_eq!(t.settle().network_bytes, 0);
    t.driver.close().expect("close");
}

#[test]
fn bandwidth_limits_report_the_native_clamp_instead_of_the_requested_integer_maximum() {
    let t = Trial::new(pieces::metadata(), 64);
    let maximum = i32::MAX as u32;
    let policy = configure(&t.host, tcp(1, maximum, maximum));
    let rate = NetworkLimits::MAX_SESSION_RATE;
    let live = open(&t, &policy, tcp(1, rate, rate));
    assert_eq!(live.policy.settings(), tcp(1, maximum, maximum));
    let floor = tcp(1, 1, 1);
    let narrow = configure(&t.host, floor);
    verify(&t.host, &t.driver, t.binding, &narrow, Ready(floor));
    assert_eq!(t.settle().network_bytes, 0);
    t.driver.close().expect("close");
}

#[test]
fn changing_one_unlimited_direction_at_a_time_keeps_the_same_writer_and_safe_overlap() {
    let t = Trial::new(pieces::metadata(), 64);
    let task = t.snapshot();
    let route = |down, up| {
        let limits = NetworkLimits::new(Some(8), down, up).expect("individual rates");
        NetworkSettings::new([OutboundTcp].into(), limits).expect("outbound")
    };
    let unbounded = route(None, None);
    let up = route(None, Some(8192));
    let down = route(Some(65536), None);
    let both = tcp(8, 65536, 8192);
    let policy = configure(&t.host, unbounded);
    let mut prior = open(&t, &policy, unbounded);
    for (requested, overlap) in [(up, up), (down, both), (both, both), (unbounded, both)] {
        let next = configure(&t.host, requested);
        assert_eq!(configure(&t.host, requested), next);
        let expected = if requested == overlap {
            Ready(overlap)
        } else {
            Prepared(overlap)
        };
        let first = verify(&t.host, &t.driver, t.binding, &next, expected);
        assert_eq!(first.stage, NetworkStage::Prepare(overlap));
        assert!(first.sequence > prior.sequence);
        prior = verify(&t.host, &t.driver, t.binding, &next, Ready(requested));
        if requested == overlap {
            assert_eq!(prior, first);
        } else {
            assert_eq!(prior.stage, NetworkStage::Activate(first.sequence));
        }
        assert_eq!(t.snapshot(), task);
    }
    let closed = configure(&t.host, CLOSED);
    verify(&t.host, &t.driver, t.binding, &closed, Ready(CLOSED));
    assert_eq!(t.settle().network_bytes, 0);
    t.driver.close().expect("close");
}
