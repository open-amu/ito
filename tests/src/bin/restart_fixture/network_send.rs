//! Forward a committed action to the surviving writer. Only a physical
//! readback matching every field may let the issuer record a response.

use super::send;
use ito_contracts::{Host, fake};
use ito_domain::{
    Binding, BindingId, NetworkCapabilities, NetworkCapability::OutboundTcp, NetworkContext,
    NetworkSettings, Session, SourcePrivacy,
};
use ito_ports::{
    network::{NetworkAction, NetworkDriver, NetworkInspection, NetworkReadback},
    session::DriverSession,
};
use ito_runtime::NetworkProgress::Prepared;
use std::{io, path::Path};

fn receive() -> String {
    io::stdin()
        .lines()
        .next()
        .expect("supervisor")
        .expect("message")
}

struct Forward(Binding);

impl DriverSession for Forward {
    fn session(&self) -> Session {
        self.0.attempt.execution.session
    }
}

impl NetworkDriver for Forward {
    fn network_capabilities(&self) -> Option<NetworkCapabilities> {
        Some([OutboundTcp].into())
    }

    fn apply_network(&self, action: &NetworkAction) {
        assert_eq!(action.binding, self.0);
        send(&format!("{} {action:?}", action.sequence.get()));
        assert_eq!(receive(), "installed");
    }

    fn inspect_network(&self, action: &NetworkAction) -> NetworkInspection {
        // The supervisor compares this entire proposed reply with the
        // actual readback before acknowledging an inspection.
        let observed = NetworkReadback {
            action: action.clone(),
            actual: action.settings(),
            listening: false,
            dht_authorized: false,
            port_mapping: false,
            connections: Default::default(),
        };
        send(&format!("{observed:?}"));
        assert_eq!(receive(), "observed");
        NetworkInspection::Observed(observed)
    }

    fn inhibit_network(&self, _: Binding) {
        panic!("unexpected change of authority during the send")
    }
}

pub(super) fn run(path: &Path) {
    let host = Host::attach(path);
    let target = receive();
    let (key, lifetime) = target.split_once(' ').expect("writer");
    let binding = Binding {
        attempt: fake::decode_attempt(key).expect("attempt"),
        id: BindingId::new(lifetime.parse().expect("lifetime")).expect("binding"),
    };
    let sender = Forward(binding);
    let worker = host.network().with_drivers(&sender);
    let policy = worker.policy().expect("profile");
    let context = NetworkContext {
        build: NetworkCapabilities::ALL,
        driver: [OutboundTcp].into(),
        probe: NetworkCapabilities::ALL,
        source: NetworkCapabilities::ALL,
        user: NetworkCapabilities::ALL,
        privacy: SourcePrivacy::Public,
        output_authorized: true,
    };
    let drive = || worker.drive(&worker.prepare(&policy, binding).expect("prepare"), context);
    assert_eq!(drive(), Ok(Prepared(NetworkSettings::CLOSED)));
    panic!("activation must be interrupted: {:?}", drive());
}
