//! An interrupted policy change cannot be resolved by replaying the send.
//! A pause closes the physical route before the host samples it again.

use super::*;
use ito_engine::network::plan_session;
use ito_ports::network::NetworkSequence;
use ito_runtime::WorkerError;

// Stop at the durable boundary between the host acquiring its only send
// right and handing that action to the native worker.
fn commit_before_send(t: &Trial, policy: &NetworkSnapshot) -> NetworkAction {
    let snapshot = t
        .host
        .store
        .session_snapshot(t.host.history, t.binding)
        .expect("predecessor");
    assert_eq!(&snapshot.policy, policy.policy());
    let plan = plan_session(
        t.host.history,
        policy.policy(),
        &snapshot.facts,
        t.binding,
        context(),
        &snapshot.status,
    )
    .expect("eligible")
    .expect("new send");
    t.host
        .store
        .commit_session(&plan)
        .expect("consume send right");
    assert_eq!(plan.next().phase, NetworkPhase::Pending);
    plan.next().action.clone()
}

#[test]
fn a_historical_activation_cannot_replace_a_live_route_or_consume_its_next_sequence() {
    let t = Trial::new(pieces::metadata(), 64);
    let limits = tcp(8, 65536, 8192);
    let active = open(&t, &configure(&t.host, limits), limits);
    let next = NetworkSequence::new(active.sequence.get() + 1).expect("next");
    for previous in [CLOSED, limits, tcp(8, i32::MAX as u32 - 1, 8192)] {
        let prior = NetworkAction {
            stage: NetworkStage::HistoricalActivation(active.sequence, previous),
            sequence: next,
            ..active.clone()
        };
        t.driver.apply_network(&prior);
        observed(&t.driver, &active, limits);
    }
    let lower = tcp(1, 1024, 1024);
    let policy = configure(&t.host, lower);
    let fresh = verify(&t.host, &t.driver, t.binding, &policy, Ready(lower));
    assert_eq!(fresh.sequence, next);
    t.driver.close().expect("close");
}

#[test]
fn pausing_fences_the_live_route_and_resuming_requires_another_closed_preparation() {
    let t = Trial::new(pieces::metadata(), 64);
    let task = t.confirm(&[file(2)]);
    let id = task.execution().task;
    let limits = tcp(8, 65536, 8192);
    let policy = configure(&t.host, limits);
    let active = open(&t, &policy, limits);
    t.host
        .service
        .submit(t.client.pause(3, id, task.control_version()))
        .expect("pause");
    assert_eq!(t.drive(), Progress::Applied);
    assert!(t.settle().paused);
    let fenced = NetworkInspection::Fenced(active.clone());
    assert_eq!(t.driver.inspect_network(&active), fenced);

    t.host
        .service
        .submit(t.client.resume(4, id, t.snapshot().control_version()))
        .expect("resume");
    assert_eq!(t.drive(), Progress::Applied);
    assert!(!t.settle().paused);
    t.driver.apply_network(&active);
    assert_eq!(t.driver.inspect_network(&active), fenced);

    let restored = open(&t, &policy, limits);
    assert_ne!(restored.control_version, active.control_version);
    assert_eq!(restored.control_version, t.snapshot().control_version());
    assert!(restored.sequence > active.sequence);
    t.driver.close().expect("close");
}

#[test]
fn a_lost_contraction_exposes_the_old_physical_limits_until_the_runtime_fences_them() {
    let t = Trial::new(pieces::metadata(), 64);
    let wider = tcp(8, 65536, 8192);
    let active = open(&t, &configure(&t.host, wider), wider);
    let lower = tcp(4, 32768, 4096);
    let narrow = configure(&t.host, lower);
    let lost = commit_before_send(&t, &narrow);
    assert_eq!(lost.stage, NetworkStage::Prepare(lower));
    assert!(lost.sequence > active.sequence);

    // The physical evidence still belongs to the older send. The driver
    // must not attribute it to the narrower action or invite another wait.
    let NetworkInspection::Observed(stale) = t.driver.inspect_network(&lost) else {
        panic!("the earlier allocation is still physically active")
    };
    assert_eq!(stale.actual, wider);
    assert_eq!(stale.action, active);
    assert!(!stale.matches(&lost));
    let worker = t.host.network().with_drivers(&t.driver);
    let step = || {
        let target = worker
            .prepare(&narrow, t.binding)
            .expect("latest assignment");
        worker.drive(&target, context())
    };
    assert_eq!(step(), Err(WorkerError::UnmatchedReply));
    let denied = t
        .host
        .store
        .network_status(t.host.history, t.binding)
        .expect("invalidated");
    assert!(!denied.settled);
    let latest = denied.latest.expect("no replacement yet");
    assert_eq!(latest.action, lost);
    assert_eq!(latest.phase, NetworkPhase::Unverified);
    assert_eq!(latest.overlap, CLOSED);

    let fenced = NetworkInspection::Fenced(lost.clone());
    assert_eq!(t.driver.inspect_network(&lost), fenced);
    t.driver.apply_network(&lost);
    assert_eq!(t.driver.inspect_network(&lost), fenced);
    assert_eq!(step(), Ok(Pending(CLOSED)));
    let new = open(&t, &narrow, lower);
    assert!(new.sequence > lost.sequence);
    assert_eq!(t.settle().network_bytes, 0);
    t.driver.close().expect("close");
}

#[test]
fn an_unobserved_preparation_cannot_authorize_a_forged_activation() {
    let t = Trial::new(pieces::metadata(), 64);
    let policy = configure(&t.host, tcp(8, 65536, 8192));
    let first = commit_before_send(&t, &policy);
    assert_eq!(first.stage, NetworkStage::Prepare(CLOSED));
    t.driver.apply_network(&first);
    let forged = NetworkAction {
        stage: NetworkStage::Activate(first.sequence),
        sequence: NetworkSequence::new(first.sequence.get() + 1).expect("later sequence"),
        ..first
    };
    t.driver.apply_network(&forged);
    assert_eq!(
        t.driver.inspect_network(&forged),
        NetworkInspection::Fenced(forged)
    );
    assert_eq!(t.settle().network_bytes, 0);
    t.driver.close().expect("close");
}
