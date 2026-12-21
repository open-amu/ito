//! Stall at the policy commit or inside the first external send. Only the
//! parent may advance past the barrier, by terminating the process.

use ito_contracts::{Host, fake, writer};
use ito_domain::{
    Binding, BindingId, NetworkCapabilities,
    NetworkCapability::{Dht, HttpsTracker, OutboundTcp},
    NetworkConditions, NetworkContext, NetworkLimits, NetworkSettings, Session, SourcePrivacy,
};
use ito_ports::{
    acceptance::EngineService,
    network::{NetworkAction, NetworkDriver, NetworkInspection},
    session::DriverSession,
};
use std::{io, path::Path};

pub(super) fn run(path: &Path) {
    let host = Host::attach(path);
    let worker = host.network();
    let initial = worker.policy().expect("load profile");
    let settings = NetworkSettings::new(
        [OutboundTcp].into(),
        NetworkLimits::new(8, 65536, 8192).expect("limits"),
    )
    .expect("settings");
    let restricted = NetworkConditions {
        metered: true,
        ..Default::default()
    };
    let policy = worker
        .configure(&initial, settings, restricted)
        .expect("commit");
    super::send(&policy.policy().network_version().get().to_string());
    assert!(io::stdin().lines().next().is_none());
}

struct HeldSender(Session);

impl DriverSession for HeldSender {
    fn session(&self) -> Session {
        self.0
    }
}

impl NetworkDriver for HeldSender {
    fn apply_network(&self, action: &NetworkAction) {
        super::send(&format!(
            "{} {} {}",
            fake::key(action.binding.attempt),
            action.binding.id.get(),
            action.sequence.get()
        ));
        assert!(io::stdin().lines().next().is_none());
    }

    fn inspect_network(&self, _: &NetworkAction) -> NetworkInspection {
        panic!("parent must kill the sender before inspection")
    }

    fn inhibit_network(&self, _: Binding) {
        panic!("unexpected inhibition before the barrier")
    }
}

pub(super) fn apply(path: &Path) {
    let host = Host::attach(path);
    let client = host.client(1);
    let receipt = host
        .service
        .submit(client.create(1, 10, 20))
        .expect("create");
    let ready = host.snapshot(client.scope, receipt.task);
    let (sent, attempt) = host.dispatch(&ready, 1);
    host.observe(&sent, writer(attempt, 7));
    let binding = Binding {
        attempt,
        id: BindingId::new(7).expect("binding"),
    };

    let worker = host.network();
    let initial = worker.policy().expect("initial");
    let settings = NetworkSettings::new(
        [OutboundTcp, HttpsTracker, Dht].into(),
        NetworkLimits::new(8, 65536, 8192).expect("limits"),
    )
    .expect("policy");
    let policy = worker
        .configure(&initial, settings, Default::default())
        .expect("configure");
    let private = NetworkContext {
        build: NetworkCapabilities::ALL,
        driver: NetworkCapabilities::ALL,
        probe: NetworkCapabilities::ALL,
        source: NetworkCapabilities::ALL,
        user: NetworkCapabilities::ALL,
        privacy: SourcePrivacy::Private,
        output_authorized: true,
    };
    let sender = HeldSender(host.session);
    let result = worker
        .with_drivers(&sender)
        .drive(&worker.prepare(&policy, binding).expect("target"), private);
    panic!("sender exited before SIGKILL: {result:?}");
}
