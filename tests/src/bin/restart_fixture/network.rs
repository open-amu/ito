//! Stall at the policy commit or inside either network send. Only the
//! parent may advance past the barrier, by terminating the process.

use ito_contracts::{Host, fake, writer};
use ito_domain::{
    Binding, BindingId, NetworkCapabilities,
    NetworkCapability::{Dht, HttpsTracker, OutboundTcp},
    NetworkConditions, NetworkContext, NetworkLimits, NetworkSettings, Session, SourcePrivacy,
};
use ito_ports::{
    acceptance::EngineService,
    network::{NetworkAction, NetworkDriver, NetworkInspection, NetworkReadback, NetworkStage},
    session::DriverSession,
};
use std::{io, path::Path};

pub(super) fn run(path: &Path) {
    let host = Host::attach(path);
    let worker = host.network();
    let initial = worker.policy().expect("load profile");
    let settings = NetworkSettings::new(
        [OutboundTcp].into(),
        NetworkLimits::new(Some(8), Some(65536), Some(8192)).expect("limits"),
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Hold {
    Preparation,
    Activation,
    SharedActivation,
}

struct HeldSender {
    session: Session,
    hold: Hold,
}

impl DriverSession for HeldSender {
    fn session(&self) -> Session {
        self.session
    }
}

impl NetworkDriver for HeldSender {
    fn network_capabilities(&self) -> Option<ito_domain::NetworkCapabilities> {
        Some(ito_domain::NetworkCapabilities::ALL)
    }

    fn apply_network(&self, action: &NetworkAction) {
        match action.stage {
            NetworkStage::HistoricalPreparation(_) | NetworkStage::HistoricalActivation(..) => {
                panic!("new historical send")
            }
            NetworkStage::Prepare(settings) => {
                assert_eq!(settings, NetworkSettings::CLOSED);
                if self.hold != Hold::Preparation {
                    return;
                }
            }
            NetworkStage::Activate(_) => {
                assert_ne!(self.hold, Hold::Preparation);
                assert_ne!(action.settings(), NetworkSettings::CLOSED);
            }
        }
        super::send(&format!(
            "{} {} {}",
            fake::key(action.binding.attempt),
            action.binding.id.get(),
            action.sequence.get()
        ));
        assert!(io::stdin().lines().next().is_none());
    }

    fn inspect_network(&self, action: &NetworkAction) -> NetworkInspection {
        assert_ne!(self.hold, Hold::Preparation);
        assert_eq!(action.stage, NetworkStage::Prepare(NetworkSettings::CLOSED));
        NetworkInspection::Observed(NetworkReadback {
            action: action.clone(),
            actual: NetworkSettings::CLOSED,
            listening: false,
            dht_authorized: false,
            port_mapping: false,
            connections: Default::default(),
        })
    }

    fn inhibit_network(&self, _: Binding) {
        panic!("unexpected inhibition before the barrier")
    }
}

pub(super) fn apply(path: &Path, hold: Hold) {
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
        NetworkLimits::new(Some(8), Some(65536), Some(8192)).expect("limits"),
    )
    .expect("policy");
    let policy = if hold == Hold::SharedActivation {
        let shares = std::num::NonZeroU8::new(4).expect("four shares");
        worker.configure_shared(&initial, settings, Default::default(), shares)
    } else {
        worker.configure(&initial, settings, Default::default())
    }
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
    let sender = HeldSender {
        session: host.session,
        hold,
    };
    let worker = worker.with_drivers(&sender);
    let drive = || worker.drive(&worker.prepare(&policy, binding).expect("target"), private);
    if hold != Hold::Preparation {
        assert_eq!(
            drive(),
            Ok(ito_runtime::NetworkProgress::Prepared(
                NetworkSettings::CLOSED
            ))
        );
    }
    let result = drive();
    panic!("sender exited before SIGKILL: {result:?}");
}
