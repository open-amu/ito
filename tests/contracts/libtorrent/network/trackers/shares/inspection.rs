//! A repeated send to libtorrent may be silently rejected. Count calls at the
//! driver's entrance so that rejection cannot hide a replay by the host.

use super::*;
use ito_ports::session::DriverSession;
use std::cell::Cell;

pub(super) struct Counted<'a> {
    driver: &'a Driver,
    sends: Cell<u64>,
    queries: Cell<u64>,
}

impl<'a> Counted<'a> {
    pub(super) fn new(driver: &'a Driver) -> Self {
        Self {
            driver,
            sends: Cell::new(0),
            queries: Cell::new(0),
        }
    }

    pub(super) fn calls(&self) -> (u64, u64) {
        (self.sends.get(), self.queries.get())
    }
}

impl DriverSession for Counted<'_> {
    fn session(&self) -> ito_domain::Session {
        self.driver.session()
    }
}

impl NetworkDriver for Counted<'_> {
    fn network_capabilities(&self) -> Option<NetworkCapabilities> {
        self.driver.network_capabilities()
    }

    fn accepts_network_source(&self, privacy: SourcePrivacy) -> bool {
        self.driver.accepts_network_source(privacy)
    }

    fn route_ceiling(&self, settings: NetworkSettings) -> NetworkCapabilities {
        self.driver.route_ceiling(settings)
    }

    fn network_hold(&self, binding: Binding) -> Option<NetworkHold> {
        self.driver.network_hold(binding)
    }

    fn apply_network(&self, action: &NetworkAction) {
        self.sends.set(self.sends.get() + 1);
        self.driver.apply_network(action);
    }

    fn inspect_network(&self, action: &NetworkAction) -> NetworkInspection {
        self.queries.set(self.queries.get() + 1);
        self.driver.inspect_network(action)
    }

    fn inhibit_network(&self, binding: Binding) {
        self.driver.inhibit_network(binding);
    }
}
