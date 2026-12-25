//! Reopening SQLite never grants a second physical send for an installed
//! action. Only direct measurement of the live session can revive its proof.

#[path = "../../../faults/network/physical.rs"]
mod physical;

use super::*;
use ito_domain::Session;
use ito_ports::session::DriverSession;
use std::cell::Cell;

struct QueryOnly<'a> {
    driver: &'a Driver,
    installed: &'a NetworkAction,
    queries: Cell<usize>,
}

impl DriverSession for QueryOnly<'_> {
    fn session(&self) -> Session {
        self.driver.session()
    }
}

impl NetworkDriver for QueryOnly<'_> {
    fn network_capabilities(&self) -> Option<ito_domain::NetworkCapabilities> {
        self.driver.network_capabilities()
    }

    fn network_hold(&self, binding: Binding) -> Option<NetworkHold> {
        self.driver.network_hold(binding)
    }

    fn apply_network(&self, _: &NetworkAction) {
        panic!("reopening consumed an existing send twice")
    }

    fn inspect_network(&self, action: &NetworkAction) -> NetworkInspection {
        assert_eq!(action, self.installed);
        self.queries.set(self.queries.get() + 1);
        self.driver.inspect_network(action)
    }

    fn inhibit_network(&self, _: Binding) {
        panic!("the live resource allocation still matches")
    }
}

#[test]
fn a_restarted_host_recovers_the_physical_setting_by_inspection_without_resending() {
    let mut t = Trial::new(pieces::metadata(), 64);
    let limits = tcp(8, 65536, 8192);
    let policy = configure(&t.host, limits);
    let installed = open(&t, &policy, limits);
    t.host.close();
    t.host = t.db.reopen();
    let before = t
        .host
        .store
        .network_status(t.host.history, t.binding)
        .expect("lost host");
    assert!(!before.settled);
    assert_eq!(
        before.latest.expect("same assignment").phase,
        NetworkPhase::Unverified
    );

    let resolver = QueryOnly {
        driver: &t.driver,
        installed: &installed,
        queries: Cell::new(0),
    };
    let worker = t.host.network().with_drivers(&resolver);
    let policy = worker.policy().expect("reloaded policy");
    let result = wait(|| {
        let target = worker.prepare(&policy, t.binding).expect("reloaded target");
        let progress = worker.drive(&target, context()).expect("live query");
        (!matches!(progress, Pending(_))).then_some(progress)
    });
    assert_eq!(result, Ready(limits));
    assert!(resolver.queries.get() > 0);
    assert_eq!(committed(&t.host, t.binding), installed);
    assert_eq!(t.settle().network_bytes, 0);
    t.driver.close().expect("close");
}
