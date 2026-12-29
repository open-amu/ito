//! Native closure can fail independently of the sequence fence. Only a
//! physically closed session can certify retirement of an unanswered send.

use super::*;
use ito_domain::{
    Attempt, Binding, BindingId, ControlVersion, CreateAttempt, Execution, ExecutionId, Generation,
    InstanceEpoch, InstanceId, NetworkCapabilities, NetworkCapability, NetworkContext,
    NetworkLimits, NetworkPolicy, Revision, Session, SourcePrivacy, TaskId,
};
use ito_ports::store::{History, ProfileId, StoreEpoch};

fn open() -> NetworkSettings {
    NetworkSettings::new(
        [NetworkCapability::OutboundTcp].into(),
        NetworkLimits::new(4, 128, 64).expect("limits"),
    )
    .expect("outbound TCP")
}

fn query(sequence: u64) -> NetworkAction {
    let all = NetworkCapabilities::ALL;
    NetworkAction {
        history: History {
            profile: ProfileId::new(1).expect("profile"),
            epoch: StoreEpoch::new(1).expect("store"),
        },
        binding: Binding {
            attempt: CreateAttempt {
                execution: Execution {
                    task: TaskId::new(1).expect("task"),
                    id: ExecutionId::new(1).expect("execution"),
                    generation: Generation::new(1).expect("generation"),
                    session: Session {
                        instance: InstanceId::new(1).expect("instance"),
                        epoch: InstanceEpoch::new(1).expect("epoch"),
                    },
                },
                number: Attempt::new(1).expect("attempt"),
            },
            id: BindingId::new(1).expect("writer"),
        },
        sequence: NetworkSequence::new(sequence).expect("sequence"),
        stage: NetworkStage::Prepare(NetworkSettings::CLOSED),
        revision: Revision::new(3).expect("revision"),
        control_version: ControlVersion::INITIAL,
        policy: NetworkPolicy::initial()
            .configure(open(), Default::default())
            .expect("policy")
            .expect("changed"),
        context: NetworkContext {
            build: all,
            driver: all,
            probe: all,
            source: all,
            user: all,
            privacy: SourcePrivacy::Public,
            output_authorized: true,
        },
    }
}

#[test]
fn a_failed_withdrawal_is_inconsistent_for_older_current_and_newer_queries() {
    for sequence in [1, 2, 3] {
        let mut route = Route::default();
        let mut installed = query(2);
        installed.stage = NetworkStage::Activate(query(1).sequence);
        route.install(installed);
        assert!(route.inhibit());
        let action = query(sequence);
        assert_eq!(
            route.inspect(
                action.clone(),
                Some(open()),
                false,
                NetworkConnections::default()
            ),
            NetworkInspection::Inconsistent
        );
        assert_eq!(
            route.inspect(
                action.clone(),
                Some(NetworkSettings::CLOSED),
                false,
                NetworkConnections::default()
            ),
            NetworkInspection::Fenced(action)
        );
        assert!(!route.newer(query(sequence.max(2)).sequence));
    }
}

#[test]
fn an_unassigned_session_cannot_explain_an_open_transport() {
    for actual in [Some(open()), None] {
        let mut route = Route::default();
        assert_eq!(
            route.inspect(query(1), actual, false, NetworkConnections::default()),
            NetworkInspection::Inconsistent
        );
        assert!(route.inhibit());
        assert_eq!(
            route.inspect(
                query(1),
                Some(NetworkSettings::CLOSED),
                false,
                NetworkConnections::default()
            ),
            NetworkInspection::Fenced(query(1))
        );
    }
}

#[test]
fn late_queries_do_not_mistake_a_new_installation_for_a_failed_withdrawal() {
    let mut route = Route::default();
    let mut current = query(2);
    current.stage = NetworkStage::Activate(query(1).sequence);
    route.install(current.clone());
    assert_eq!(
        route.inspect(query(1), Some(open()), false, NetworkConnections::default()),
        NetworkInspection::Pending
    );
    assert!(
        matches!(route.inspect(current.clone(), Some(open()), false, NetworkConnections::default()), NetworkInspection::Observed(readback)
        if readback.action == current && readback.actual == open())
    );
}

#[test]
fn shutdown_cannot_confirm_an_open_grant_or_hide_a_failed_withdrawal() {
    let mut route = Route::default();
    let mut action = query(2);
    action.stage = NetworkStage::Activate(query(1).sequence);
    route.install(action.clone());
    assert_eq!(
        route.inspect(
            action.clone(),
            Some(open()),
            true,
            NetworkConnections::default()
        ),
        NetworkInspection::Pending
    );
    assert_eq!(
        route.inspect(query(3), Some(open()), true, NetworkConnections::default()),
        NetworkInspection::Inconsistent
    );
    assert!(route.inhibit());
    for mut retired in [route, Route::default()] {
        assert_eq!(
            retired.inspect(
                action.clone(),
                Some(open()),
                true,
                NetworkConnections::default()
            ),
            NetworkInspection::Inconsistent
        );
        assert_eq!(
            retired.inspect(
                action.clone(),
                Some(NetworkSettings::CLOSED),
                true,
                NetworkConnections::default()
            ),
            NetworkInspection::Fenced(action.clone())
        );
    }
}

#[test]
fn a_replacement_cannot_reoffer_before_readback_or_after_inhibition() {
    let mut route = Route::default();
    let mut action = query(2);
    action.stage = NetworkStage::Activate(query(1).sequence);
    route.install(action.clone());
    assert!(route.verified().is_none());
    route.inspect(
        action.clone(),
        Some(open()),
        false,
        NetworkConnections::default(),
    );
    assert_eq!(route.verified(), Some(&action));
    assert!(route.inhibit());
    assert!(route.verified().is_none());
}
