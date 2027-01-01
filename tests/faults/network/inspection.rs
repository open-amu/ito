//! Reopen the exact store left by a sender killed inside the apply call.
//! No reissued grant or restored copy can validate the lost response.

use super::{Database, kill_owner};
use ito_contracts::{Host, fake};
use ito_domain::{
    Binding, BindingId,
    NetworkCapability::{Dht, HttpsTracker, OutboundTcp},
    NetworkDenial, NetworkLimits, NetworkSettings, Session, SourcePrivacy,
};
use ito_ports::{
    network::{
        NetworkAction, NetworkDriver, NetworkInspection, NetworkPhase, NetworkReadback,
        NetworkSessionStore, NetworkStage, NetworkStatus,
    },
    session::DriverSession,
    store::StoreFailure,
};
use ito_runtime::{
    NetworkProgress,
    NetworkProgress::{Pending, Prepared, Ready},
};
use std::cell::Cell;

struct Inspector {
    interrupted: NetworkAction,
    inspections: Cell<u32>,
}

impl DriverSession for Inspector {
    fn session(&self) -> Session {
        self.interrupted.binding.attempt.execution.session
    }
}

impl NetworkDriver for Inspector {
    fn network_capabilities(&self) -> Option<ito_domain::NetworkCapabilities> {
        Some(ito_domain::NetworkCapabilities::ALL)
    }

    fn apply_network(&self, _: &NetworkAction) {
        panic!("a killed sender has already consumed the only send right")
    }

    fn inspect_network(&self, action: &NetworkAction) -> NetworkInspection {
        assert_eq!(action, &self.interrupted);
        self.inspections.set(self.inspections.get() + 1);
        if self.inspections.get() == 1 {
            return NetworkInspection::Pending;
        }
        NetworkInspection::Observed(observed(&self.interrupted))
    }

    fn inhibit_network(&self, _: Binding) {
        panic!("no stale or mismatched authority")
    }
}

pub(super) fn observed(action: &NetworkAction) -> NetworkReadback {
    NetworkReadback {
        action: action.clone(),
        actual: action.settings(),
        listening: false,
        dht_authorized: false,
        port_mapping: false,
        connections: Default::default(),
    }
}

pub(super) fn inspect_only(host: &Host, pending: &NetworkStatus, progress: NetworkProgress) {
    let interrupted = &pending.latest.as_ref().expect("outstanding action").action;
    let binding = interrupted.binding;
    let policy = host.network().policy().expect("same profile");
    assert_eq!(&interrupted.policy, policy.policy());
    let inspector = Inspector {
        interrupted: interrupted.clone(),
        inspections: Cell::new(0),
    };
    let worker = host.network().with_drivers(&inspector);
    let inspect = || {
        worker.drive(
            &worker.prepare(&policy, binding).expect("target"),
            interrupted.context,
        )
    };
    assert_eq!(inspect(), Ok(Pending(NetworkSettings::CLOSED)));
    assert_eq!(
        host.store.network_status(host.history, binding),
        Ok(pending.clone())
    );
    assert_eq!(inspect(), Ok(progress));
    assert_eq!(inspector.inspections.get(), 2);
}

pub(super) fn absent(host: &Host, missing: &NetworkAction, available: &NetworkAction) {
    let inspector = Inspector {
        interrupted: available.clone(),
        inspections: Cell::new(0),
    };
    let worker = host.network().with_drivers(&inspector);
    let policy = worker.policy().expect("policy");
    let target = worker.prepare(&policy, missing.binding).expect("live");
    assert_eq!(
        worker.drive(&target, missing.context),
        Err(ito_runtime::WorkerError::DriverNotBuilt(
            missing.binding.attempt.execution.session
        ))
    );
    assert_eq!(inspector.inspections.get(), 0);
}

#[test]
fn a_crash_inside_preparation_preserves_the_original_denials_and_permits_only_inspection() {
    check_interrupted_send("network-apply");
}

#[test]
fn a_crash_inside_activation_preserves_its_preparation_and_never_reissues_the_grant() {
    check_interrupted_send("network-activate");
}

#[test]
fn a_killed_sender_preserves_its_share_without_regranting_the_full_budget() {
    check_interrupted_send("network-shared");
}

fn check_interrupted_send(role: &str) {
    let db = Database::temporary();
    db.create().close();
    let message = kill_owner(&db, role);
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

    let host = db.reopen_after_kill();
    let original = host
        .store
        .network_origin(host.history, binding)
        .expect("load origin")
        .expect("durable origin");
    assert_eq!(original.binding, binding);
    assert_eq!(original.history, host.history);
    assert_eq!(
        original.stage,
        NetworkStage::Prepare(NetworkSettings::CLOSED)
    );
    assert_eq!(original.context.privacy, SourcePrivacy::Private);
    assert!(original.policy.settings().capabilities().contains(Dht));
    assert_eq!(
        original.effective().denial(Dht),
        Some(NetworkDenial::Privacy)
    );
    let shares = if role == "network-shared" { 4 } else { 1 };
    assert_eq!(u32::from(original.policy.budget_shares().get()), shares);
    assert_eq!(
        original.policy.settings().limits(),
        NetworkLimits::new(Some(8), Some(65536), Some(8192))
    );
    let observed = NetworkSettings::new(
        [OutboundTcp, HttpsTracker].into(),
        NetworkLimits::new(Some(8 / shares), Some(65536 / shares), Some(8192 / shares))
            .expect("limits"),
    )
    .expect("site only");
    assert_eq!(original.effective().settings(), observed);
    let pending = host
        .store
        .network_status(host.history, binding)
        .expect("crash record");
    let latest = pending.latest.as_ref().expect("pending");
    assert_eq!(latest.phase, NetworkPhase::Pending);
    let interrupted = &latest.action;
    assert_eq!(interrupted.sequence.get(), sequence);
    assert_eq!(interrupted.context, original.context);
    assert_eq!(interrupted.policy, original.policy);
    let progress = match interrupted.stage {
        NetworkStage::HistoricalPreparation(_) | NetworkStage::HistoricalActivation(..) => {
            panic!("new historical send")
        }
        NetworkStage::Prepare(range) => {
            assert_eq!(role, "network-apply");
            assert_eq!(pending.published, None);
            assert_eq!(interrupted, &original);
            assert_eq!(range, NetworkSettings::CLOSED);
            Prepared(range)
        }
        NetworkStage::Activate(prior) => {
            assert!(matches!(role, "network-activate" | "network-shared"));
            assert_eq!(prior, original.sequence);
            assert_eq!(pending.published, Some(prior));
            assert!(interrupted.sequence > prior);
            assert_eq!(interrupted.settings(), observed);
            Ready(observed)
        }
    };
    inspect_only(&host, &pending, progress);
    let proof = host
        .store
        .network_status(host.history, binding)
        .expect("verified");
    assert!(proof.settled);
    assert_eq!(proof.last_issued, Some(interrupted.sequence));
    assert_eq!(proof.published, proof.last_issued);
    assert_eq!(
        proof.latest.expect("observed").phase,
        NetworkPhase::Confirmed
    );

    let backup = Database::temporary();
    host.store.backup(&backup.path()).expect("backup");
    host.close();
    let restored = backup.restore();
    assert_eq!(
        restored.network().policy().expect("reset").policy(),
        &ito_domain::NetworkPolicy::initial()
    );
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
