//! Verify the commit boundary from inside the driver. Inspections can lose
//! replies or expose drift, but never write the missing settings themselves.

use super::*;
use ito_domain::{
    NetworkCapability::{Listen, PortMapping},
    Session,
};
use ito_ports::{
    network::{NetworkAction, NetworkDriver, NetworkPhase, NetworkReadback, NetworkSessionStore},
    session::DriverSession,
};
use std::cell::{Cell, RefCell};

pub(super) fn sample<R: ito_ports::session::DriverResolver<Driver: NetworkDriver> + ?Sized>(
    worker: &ito_runtime::Network<'_, ito_sqlite::SqliteStore, R>,
    policy: &NetworkSnapshot,
    binding: Binding,
    context: NetworkContext,
) -> Result<ito_runtime::NetworkProgress, WorkerError> {
    let target = worker.prepare(policy, binding)?;
    worker.drive(&target, context)
}

pub(super) fn observed(action: &NetworkAction) -> NetworkReadback {
    let actual = action.effective().settings();
    let features = actual.capabilities();
    NetworkReadback {
        action: action.clone(),
        actual,
        listening: features.contains(Listen),
        dht_running: features.contains(Dht),
        port_mapping: features.contains(PortMapping),
        connections: Default::default(),
    }
}

pub(super) struct Driver<'a> {
    host: &'a Host,
    session: Session,
    inspect: Cell<fn(&NetworkAction) -> NetworkInspection>,
    on_send: Option<&'a dyn Fn(&NetworkAction)>,
    sent: RefCell<Vec<NetworkAction>>,
    inspected: RefCell<Vec<NetworkAction>>,
    inhibited: RefCell<Vec<Binding>>,
}

impl<'a> Driver<'a> {
    pub(super) fn new(host: &'a Host) -> Self {
        Self {
            host,
            session: host.session,
            inspect: Cell::new(|action| NetworkInspection::Observed(observed(action))),
            on_send: None,
            sent: RefCell::default(),
            inspected: RefCell::default(),
            inhibited: RefCell::default(),
        }
    }

    pub(super) fn serving(mut self, session: Session) -> Self {
        self.session = session;
        self
    }

    pub(super) fn during_send(mut self, callback: &'a dyn Fn(&NetworkAction)) -> Self {
        self.on_send = Some(callback);
        self
    }

    pub(super) fn respond(&self, inspect: fn(&NetworkAction) -> NetworkInspection) {
        self.inspect.set(inspect);
    }

    pub(super) fn actions(&self) -> Vec<NetworkAction> {
        self.sent.borrow().clone()
    }

    pub(super) fn inspections(&self) -> Vec<NetworkAction> {
        self.inspected.borrow().clone()
    }

    pub(super) fn inhibitions(&self) -> Vec<Binding> {
        self.inhibited.borrow().clone()
    }
}

impl DriverSession for Driver<'_> {
    fn session(&self) -> Session {
        self.session
    }
}

impl NetworkDriver for Driver<'_> {
    fn apply_network(&self, action: &NetworkAction) {
        assert_eq!(action.binding.attempt.execution.session, self.session);
        assert_eq!(action.history, self.host.history);
        let committed = self
            .host
            .store
            .network_status(action.history, action.binding)
            .expect("independently committed status")
            .latest
            .expect("send right");
        assert_eq!(committed.phase, NetworkPhase::Pending);
        assert_eq!(&committed.action, action);
        assert!(
            self.sent
                .borrow()
                .iter()
                .all(|previous| previous.binding != action.binding
                    || previous.sequence < action.sequence)
        );
        self.sent.borrow_mut().push(action.clone());
        if let Some(callback) = self.on_send {
            callback(action);
        }
    }

    fn inspect_network(&self, action: &NetworkAction) -> NetworkInspection {
        self.inspected.borrow_mut().push(action.clone());
        (self.inspect.get())(action)
    }

    fn inhibit_network(&self, binding: Binding) {
        self.inhibited.borrow_mut().push(binding);
    }
}
