//! Keep the native driver alive when its host dies after delivery but before
//! confirmation. The recovery pass gets inspection rights only.

use super::*;
use crate::peer;
use ito_contracts::fake;
use ito_ports::network::{NetworkReadback, NetworkSequence};

fn deliver(driver: &Driver, template: &NetworkAction, wire: &str) -> NetworkAction {
    let (sequence, body) = wire.split_once(' ').expect("committed network action");
    let sent = NetworkAction {
        sequence: NetworkSequence::new(sequence.parse().expect("sequence")).expect("send"),
        ..template.clone()
    };
    assert_eq!(body, format!("{sent:?}"));
    assert_eq!(driver.network_hold(sent.binding), None);
    driver.apply_network(&sent);
    observed(driver, &sent, sent.settings());
    sent
}

fn inspect(driver: &Driver, sent: &NetworkAction, wire: &str) {
    let NetworkInspection::Observed(actual) = driver.inspect_network(sent) else {
        panic!("physical setting disappeared")
    };
    assert_eq!(
        actual,
        NetworkReadback {
            action: sent.clone(),
            actual: sent.settings(),
            listening: false,
            dht_authorized: false,
            port_mapping: false,
            connections: Default::default(),
        }
    );
    assert_eq!(wire, format!("{actual:?}"));
}

fn interrupt(activate: bool, limits: NetworkSettings) {
    let mut trial = Trial::new(pieces::metadata(), 64);
    let binding = trial.binding;
    let driver = &trial.driver;
    let task = trial.snapshot();
    let sibling = (!activate).then(|| group::sibling(&trial));
    let policy = configure(&trial.host, limits);
    let totals = trial.db.totals();
    let template = NetworkAction {
        history: trial.host.history,
        binding,
        policy: policy.policy().clone(),
        context: context(),
        revision: task.revision(),
        transfer: Default::default(),
        control_version: task.control_version(),
        sequence: NetworkSequence::new(1).expect("first send"),
        stage: NetworkStage::Prepare(CLOSED),
    };
    assert_eq!(driver.network_capabilities(), Some(template.context.driver));
    trial.host.close();
    let mut child = peer::Peer::start("network-send", &trial.db.path());
    let command = child.request(&format!(
        "{} {}",
        fake::key(binding.attempt),
        binding.id.get()
    ));
    let first = deliver(driver, &template, &command);
    inspect(driver, &first, &child.request("installed"));
    let pending = if activate {
        // Publication requires a second physical readback before expansion.
        inspect(driver, &first, &child.request("observed"));
        let activation = NetworkAction {
            stage: NetworkStage::Activate(first.sequence),
            ..first.clone()
        };
        let next = deliver(driver, &activation, &child.request("observed"));
        assert!(next.sequence > first.sequence);
        inspect(driver, &next, &child.request("installed"));
        next
    } else {
        first.clone()
    };
    child.crash();
    trial.host = trial.db.reopen_after_kill();
    let host = &trial.host;
    let lost = host
        .store
        .network_status(host.history, binding)
        .expect("pending");
    let record = lost.latest.expect("lost reply");
    assert_eq!(record.phase, NetworkPhase::Pending);
    assert_eq!(record.action, pending);
    assert_eq!(lost.published, activate.then_some(first.sequence));
    assert!(!lost.settled);
    let resolver = QueryOnly {
        driver,
        installed: &pending,
        queries: Cell::new(0),
    };
    let worker = host.network().with_drivers(&resolver);
    let current = worker.policy().expect("same policy");
    let target = worker.prepare(&current, binding).expect("authority");
    let expected = if activate {
        Ready(limits)
    } else {
        Restricted(CLOSED)
    };
    assert_eq!(worker.drive(&target, context()), Ok(expected));
    assert_eq!(resolver.queries.get(), 1);
    assert_eq!(committed(host, binding), pending);
    if let Some((other, second)) = sibling {
        observed(driver, &first, CLOSED);
        verify(host, &other, second, &current, Prepared(CLOSED));
        let expanded = verify(host, driver, binding, &current, Ready(limits));
        assert_eq!(expanded.stage, NetworkStage::Activate(first.sequence));
        other.close().expect("close sibling");
    }
    assert_eq!(trial.snapshot(), task);
    assert_eq!(trial.db.totals(), totals);
    assert_eq!(trial.settle().network_bytes, 0);
    trial.driver.close().expect("close");
}

#[test]
fn a_lost_preparation_keeps_the_native_route_closed_until_its_sibling_is_ready() {
    interrupt(false, tcp(8, 65536, 8192));
}

#[test]
fn a_lost_activation_is_recovered_from_the_installed_limits_without_a_second_send() {
    interrupt(true, tcp(8, 65536, 8192));
}

#[test]
fn a_killed_issuer_cannot_duplicate_an_unlimited_native_grant() {
    for rates in [(None, None), (Some(65536), None), (None, Some(8192))] {
        let budget = NetworkLimits::new(Some(8), rates.0, rates.1).expect("rates");
        let limits = NetworkSettings::new([OutboundTcp].into(), budget).expect("outbound");
        interrupt(false, limits);
        interrupt(true, limits);
    }
}

#[test]
fn a_killed_issuer_cannot_repeat_a_hundred_connection_delivery() {
    let desktop = NetworkLimits::new(Some(100), None, None).expect("task ceiling");
    let request = NetworkSettings::new([OutboundTcp].into(), desktop).expect("outbound");
    interrupt(false, request);
    interrupt(true, request);
}
