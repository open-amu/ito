//! Reopen the exact store left by a sender killed inside the apply call.
//! No reissued grant or restored copy can validate the lost response.

use super::{Database, kill_owner};
use ito_contracts::fake;
use ito_domain::{
    Binding, BindingId,
    NetworkCapability::{Dht, HttpsTracker, OutboundTcp},
    NetworkDenial, NetworkLimits, NetworkSettings, Session, SourcePrivacy,
};
use ito_ports::{
    network::{
        NetworkAction, NetworkDriver, NetworkInspection, NetworkPhase, NetworkReadback,
        NetworkSessionStore,
    },
    session::DriverSession,
    store::StoreFailure,
};
use ito_runtime::NetworkProgress::{Pending, Ready};
use std::cell::Cell;

struct Inspector {
    original: NetworkAction,
    observed: NetworkSettings,
    inspections: Cell<u32>,
}

impl DriverSession for Inspector {
    fn session(&self) -> Session {
        self.original.binding.attempt.execution.session
    }
}

impl NetworkDriver for Inspector {
    fn apply_network(&self, _: &NetworkAction) {
        panic!("a killed sender has already consumed the only send right")
    }

    fn inspect_network(&self, action: &NetworkAction) -> NetworkInspection {
        assert_eq!(action, &self.original);
        self.inspections.set(self.inspections.get() + 1);
        if self.inspections.get() == 1 {
            return NetworkInspection::Pending;
        }
        NetworkInspection::Observed(NetworkReadback {
            action: action.clone(),
            actual: self.observed,
            listening: false,
            dht_running: false,
            port_mapping: false,
            connections: Default::default(),
        })
    }

    fn inhibit_network(&self, _: Binding) {
        panic!("no stale or mismatched authority")
    }
}

#[test]
fn a_crash_inside_apply_preserves_the_original_denials_and_permits_only_inspection() {
    let db = Database::temporary();
    db.create().close();
    let message = kill_owner(&db, "network-apply");
    let mut fields = message.split_whitespace();
    let attempt = fake::decode_attempt(fields.next().expect("attempt")).expect("issued attempt");
    let lifetime = fields.next().expect("binding").parse().expect("lifetime");
    let binding = Binding {
        attempt,
        id: BindingId::new(lifetime).expect("binding ID"),
    };
    let sequence = fields
        .next()
        .expect("sequence")
        .parse::<u64>()
        .expect("issued sequence");
    assert_eq!(fields.next(), None);

    let host = db.reopen();
    let original = host
        .store
        .network_origin(host.history, binding)
        .expect("load origin")
        .expect("durable origin");
    assert_eq!(original.binding, binding);
    assert_eq!(original.history, host.history);
    assert_eq!(original.sequence.get(), sequence);
    assert_eq!(original.context.privacy, SourcePrivacy::Private);
    assert!(original.policy.settings().capabilities().contains(Dht));
    assert_eq!(
        original.effective().denial(Dht),
        Some(NetworkDenial::Privacy)
    );
    let observed = NetworkSettings::new(
        [OutboundTcp, HttpsTracker].into(),
        NetworkLimits::new(8, 65536, 8192).expect("limits"),
    )
    .expect("site only");
    assert_eq!(original.effective().settings(), observed);
    let pending = host
        .store
        .network_status(host.history, binding)
        .expect("crash record");
    assert_eq!(pending.published, None);
    let latest = pending.latest.as_ref().expect("pending");
    assert_eq!(latest.phase, NetworkPhase::Pending);
    assert_eq!(latest.action, original);
    let policy = host.network().policy().expect("same profile");
    assert_eq!(&original.policy, policy.policy());
    let inspector = Inspector {
        original: original.clone(),
        observed,
        inspections: Cell::new(0),
    };
    let worker = host.network().with_drivers(&inspector);
    assert_eq!(
        worker.drive(
            &worker.prepare(&policy, binding).expect("target"),
            original.context
        ),
        Ok(Pending(NetworkSettings::CLOSED))
    );
    assert_eq!(
        host.store.network_status(host.history, binding),
        Ok(pending)
    );
    assert_eq!(
        worker.drive(
            &worker.prepare(&policy, binding).expect("target"),
            original.context
        ),
        Ok(Ready(observed))
    );
    assert_eq!(inspector.inspections.get(), 2);
    let proof = host
        .store
        .network_status(host.history, binding)
        .expect("verified");
    assert!(proof.settled);
    assert_eq!(proof.last_issued, Some(original.sequence));
    assert_eq!(proof.published, proof.last_issued);
    assert_eq!(
        proof.latest.expect("observed").phase,
        NetworkPhase::Confirmed
    );

    let backup = Database::temporary();
    host.store.backup(&backup.path()).expect("backup");
    host.close();
    let restored = backup.restore();
    assert_ne!(restored.history, original.history);
    assert_eq!(
        restored.store.network_origin(original.history, binding),
        Err(StoreFailure::WrongEpoch)
    );
    assert_eq!(
        restored.store.network_origin(restored.history, binding),
        Ok(None)
    );
    let fresh = restored
        .store
        .network_status(restored.history, binding)
        .expect("fresh history");
    assert!(fresh.latest.is_none());
    assert!(fresh.published.is_none());
    assert!(fresh.last_issued.is_none());
    restored.close();
}
