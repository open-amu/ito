//! A correct profile version never substitutes for writer identity or ownership.

mod readback;
mod session;
mod tracker;

use super::*;
use crate::fixtures::{binding, live_tasks};
use ito_domain::{
    Attempt, BindingId, InstanceEpoch, NetworkCapabilities, NetworkCapability, NetworkDenial,
    NetworkLimits, SourcePrivacy, Task,
};
use ito_ports::store::{ProfileId, StoreEpoch};

fn history() -> History {
    History {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(1).expect("store"),
    }
}

fn context() -> NetworkContext {
    let all = NetworkCapabilities::ALL;
    NetworkContext {
        build: all,
        driver: all,
        probe: all,
        source: all,
        user: all,
        privacy: SourcePrivacy::Public,
        output_authorized: true,
    }
}

fn policy() -> NetworkPolicy {
    let request = NetworkSettings::new(
        [NetworkCapability::OutboundTcp].into(),
        NetworkLimits::new(Some(1), Some(1000), Some(2000)).expect("limits"),
    )
    .expect("settings");
    let initial = NetworkPolicy::initial();
    let plan = plan_configure(history(), &initial, request, NetworkConditions::default())
        .expect("version")
        .expect("new");
    assert!(plan.matches(history(), &initial));
    assert_eq!(
        plan_configure(
            history(),
            plan.next(),
            request,
            NetworkConditions::default()
        ),
        Ok(None)
    );
    plan.next().clone()
}

fn facts(task: Task) -> DeliverySnapshot {
    DeliverySnapshot {
        claim: Claim::held_by(&task),
        task,
        next: None,
        recovery_required: false,
        sharing_due: false,
        transfer: Default::default(),
        displaced: None,
    }
}

#[test]
fn only_the_current_running_writer_can_have_an_execution_assessment() {
    let writer = binding();
    let policy = policy();
    for task in live_tasks() {
        let view = facts(task);
        let decision = assess(history(), &policy, &view, writer, context());
        if view.task.creation() != Creation::Bound(writer.attempt.number, writer.id) {
            assert_eq!(decision, Err(PlanError::UnmatchedBinding));
            continue;
        }
        let decision = decision.expect("sole writer");
        assert_eq!(decision.history(), history());
        assert_eq!(decision.binding(), writer);
        assert_eq!(decision.revision(), view.task.revision());
        assert_eq!(decision.effective().settings(), policy.settings());
        assert_eq!(
            decision.effective().network_version(),
            policy.network_version()
        );
    }
}

#[test]
fn the_same_task_and_binding_number_cannot_reuse_a_different_writer_or_output() {
    let writer = binding();
    let mut view = facts(live_tasks()[3].clone());
    let mut older = writer;
    older.attempt.execution.session.epoch = InstanceEpoch::new(1).expect("different session");
    let mut another = writer;
    another.attempt.number = Attempt::new(2).expect("other delivery");
    let other = Binding {
        id: BindingId::new(43).expect("other binding"),
        ..writer
    };
    for stale in [older, another, other] {
        assert_eq!(
            assess(history(), &policy(), &view, stale, context()),
            Err(PlanError::UnmatchedBinding)
        );
    }
    view.recovery_required = true;
    assert_eq!(
        assess(history(), &policy(), &view, writer, context()),
        Err(DomainError::NotReady.into())
    );
    view.recovery_required = false;
    for claim in [
        Claim::Unknown,
        Claim::Free(view.task.download().output),
        Claim::Held {
            output: view.task.download().output,
            owner: older.attempt.execution,
        },
    ] {
        view.claim = claim;
        assert_eq!(
            assess(history(), &policy(), &view, writer, context()),
            Err(PlanError::OwnershipUnverified)
        );
    }
}

#[test]
fn either_pause_intent_or_a_paused_writer_blocks_the_assessment() {
    let task = live_tasks()[3].clone();
    let task_id = task.execution().task;
    let writer = binding();
    let paused = task.pause(task_id, task.control_version()).expect("pause");
    let stopped = task
        .remove(task_id, task.control_version())
        .expect("remove")
        .0;
    let marked = task.observed_pause(writer, true).expect("evidence");
    let frozen = task.freeze_after_restore().expect("hold");
    for blocked in [paused, stopped, marked, frozen] {
        assert_eq!(
            assess(history(), &policy(), &facts(blocked), writer, context()),
            Err(DomainError::NotReady.into())
        );
    }
    let missing = NetworkContext {
        output_authorized: false,
        ..context()
    };
    let decision = assess(history(), &policy(), &facts(task), writer, missing).expect("no grant");
    assert_eq!(decision.effective().settings(), NetworkSettings::CLOSED);
    assert_eq!(
        decision.effective().denial(NetworkCapability::OutboundTcp),
        Some(NetworkDenial::Output)
    );
}

#[test]
fn budget_shares_count_only_routes_with_peers_and_stop_at_the_smallest_limit() {
    use NetworkCapability::*;
    let supported = NetworkCapabilities::from([OutboundTcp, HttpTracker]);
    let bare = NetworkCapabilities::from([OutboundTcp]);
    let site = NetworkCapabilities::from([OutboundTcp, HttpsTracker]);
    let listener = NetworkCapabilities::from([Listen]);
    let count = |caps, limits, inputs: &[NetworkCapabilities]| {
        let [peers, down, up] = limits;
        let settings = NetworkSettings::new(
            caps,
            NetworkLimits::new(Some(peers), Some(down), Some(up)).expect("limits"),
        )
        .expect("host");
        budget_shares(settings, inputs.iter().copied()).get()
    };
    assert_eq!(
        budget_shares(NetworkSettings::CLOSED, [supported; 8]).get(),
        1
    );
    for (download, upload, expected) in [(None, None, 8), (None, Some(3), 3), (Some(2), None, 2)] {
        let limits = NetworkLimits::new(Some(9), download, upload).expect("connection budget");
        let open = NetworkSettings::new(supported, limits).expect("policy");
        assert_eq!(budget_shares(open, [supported; 8]).get(), expected);
    }
    assert_eq!(count(supported, [8; 3], &[]), 1);
    assert_eq!(count(bare, [8; 3], &[bare, site, listener]), 2);
    assert!(!bare.supports_route(supported));
    assert!(bare.supports_route(bare));
    assert_eq!(
        count(supported, [8; 3], &[supported, bare, site, supported]),
        2
    );
    assert_eq!(count(listener, [8; 3], &[listener; 8]), 8);
    for limits in [[2, 8, 8], [8, 2, 8], [8, 8, 2]] {
        assert_eq!(count(supported, limits, &[supported; 8]), 2);
    }
    assert_eq!(count(supported, [999; 3], &[supported; 256]), u8::MAX);
}
