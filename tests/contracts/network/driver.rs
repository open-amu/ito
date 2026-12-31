//! Verify the commit boundary from inside the driver. Inspections can lose
//! replies or expose drift, but never write the missing settings themselves.

use super::*;
use ito_domain::{
    NetworkCapability::{Listen, PortMapping},
    Session,
};
use ito_ports::{
    network::{
        NetworkAction, NetworkConnections, NetworkDriver, NetworkPhase, NetworkReadback,
        NetworkSessionStore, NetworkStage,
    },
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

// Keep each transition visible in tests that inspect competing authorities.
pub(super) fn prepare_closed<
    R: ito_ports::session::DriverResolver<Driver: NetworkDriver> + ?Sized,
>(
    worker: &ito_runtime::Network<'_, ito_sqlite::SqliteStore, R>,
    policy: &NetworkSnapshot,
    binding: Binding,
    context: NetworkContext,
) {
    assert_eq!(
        sample(worker, policy, binding, context),
        Ok(ito_runtime::NetworkProgress::Prepared(
            NetworkSettings::CLOSED
        ))
    );
}

pub(super) fn open_pair(
    worker: &ito_runtime::Network<'_, ito_sqlite::SqliteStore, Driver<'_>>,
    policy: &NetworkSnapshot,
    first: Binding,
    second: Binding,
) {
    use ito_runtime::NetworkProgress::{Ready, Restricted};
    let public = context(SourcePrivacy::Public);
    assert_eq!(
        sample(worker, policy, first, public),
        Ok(Restricted(NetworkSettings::CLOSED))
    );
    prepare_closed(worker, policy, second, public);
    for binding in [first, second] {
        assert_eq!(
            sample(worker, policy, binding, public),
            Ok(Ready(policy.policy().settings()))
        );
    }
}

pub(super) fn observed(action: &NetworkAction) -> NetworkReadback {
    let actual = action.settings();
    let features = actual.capabilities();
    NetworkReadback {
        action: action.clone(),
        actual,
        listening: features.contains(Listen),
        dht_authorized: features.contains(Dht),
        port_mapping: features.contains(PortMapping),
        connections: Default::default(),
    }
}

// These peers appear once the transport opens. Withdrawal tests supply
// their own live counts so that even a closed setting can leak a peer.
pub(super) fn connected(action: &NetworkAction, peers: NetworkConnections) -> NetworkInspection {
    let mut reply = observed(action);
    if reply.actual != NetworkSettings::CLOSED {
        reply.connections = peers;
    }
    NetworkInspection::Observed(reply)
}

pub(super) struct Driver<'a> {
    pub(super) hold: Cell<Option<ito_ports::network::NetworkHold>>,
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
            hold: Cell::new(None),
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
    fn network_capabilities(&self) -> Option<ito_domain::NetworkCapabilities> {
        Some(ito_domain::NetworkCapabilities::ALL)
    }

    fn network_hold(&self, _: Binding) -> Option<ito_ports::network::NetworkHold> {
        self.hold.get()
    }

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
        match action.stage {
            NetworkStage::HistoricalPreparation(_) | NetworkStage::HistoricalActivation(..) => {
                panic!("new historical send")
            }
            NetworkStage::Prepare(overlap) => {
                assert_eq!(action.settings(), overlap);
                assert_eq!(overlap, committed.overlap);
            }
            NetworkStage::Activate(sequence) => {
                let inspected = self.inspected.borrow();
                let previous = inspected.last().expect("fresh inspection before opening");
                assert_eq!(previous.binding, action.binding);
                assert_eq!(previous.sequence, sequence);
                assert_eq!(previous.context, action.context);
                assert_eq!(previous.policy, action.policy);
                assert_eq!(previous.control_version, action.control_version);
                assert_eq!(previous.stage, NetworkStage::Prepare(committed.overlap));
                assert!(action.sequence > sequence);
                assert_eq!(action.settings(), action.effective().settings());
            }
        }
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
