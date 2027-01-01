//! Missing confirmation must block another writer even after the native
//! transport has installed its restriction.

use super::*;
use ito_domain::DomainError;
use ito_ports::network::SessionPlan;
use ito_runtime::WorkerError;

pub(super) fn issue(pair: &Pair, index: usize, plan: &SessionPlan) {
    assert_eq!(plan.next().phase, NetworkPhase::Pending);
    pair.t.host.store.commit_session(plan).expect("one send");
    let pending = pair.current(index);
    assert!(!pending.status.settled);
    assert_eq!(pending.status.latest.as_ref(), Some(plan.next()));
    assert_eq!(
        pair.t.host.store.commit_session(plan),
        Err(StoreFailure::StalePlan)
    );
    let wrong = inspection::Counted::new(pair.driver(1 - index));
    let worker = pair.t.host.network().with_drivers(&wrong);
    let sent = &plan.next().action;
    let target = worker.prepare(&pair.policy, sent.binding).expect("pending");
    assert_eq!(
        worker.drive(&target, sent.context),
        Err(WorkerError::DriverNotBuilt(
            sent.binding.attempt.execution.session
        ))
    );
    assert_eq!(wrong.calls(), (0, 0));
    assert_eq!(pair.current(index), pending);
}

// Apply once, withholding the only observation until the caller decides
// whether the host will inspect again or replace the policy.
pub(super) fn withhold(pair: &mut Pair, index: usize, plan: &SessionPlan) -> SessionPlan {
    let action = &plan.next().action;
    let current = pair.current(index);
    let previous = pair.live[index].clone();
    let old = observed(pair.driver(index), &previous, previous.settings());
    pair.driver(index).apply_network(action);
    pair.live[index] = action.clone();
    let reply = observed(pair.driver(index), action, action.settings());
    let confirm = |readback: &NetworkReadback| {
        SessionPlan::confirm(
            pair.t.host.history,
            &current.policy,
            &current.facts,
            &current.status,
            readback,
        )
    };
    assert_eq!(confirm(&old), Err(DomainError::StaleExecution));
    let mut wrong = reply.clone();
    wrong.action.binding.id = pair.live[1 - index].binding.id;
    assert_eq!(confirm(&wrong), Err(DomainError::StaleExecution));
    let mut wrong = reply.clone();
    let instance_epoch = &mut wrong.action.binding.attempt.execution.session.epoch;
    *instance_epoch =
        ito_domain::InstanceEpoch::new(instance_epoch.get() + 1).expect("replacement");
    assert_eq!(confirm(&wrong), Err(DomainError::StaleExecution));
    assert_eq!(pair.current(index), current);
    confirm(&reply).expect("exact observation")
}

fn delayed_restriction(pair: &mut Pair, index: usize, lower: NetworkSettings) -> SessionPlan {
    let waiting = 1 - index;
    let blocked = pair.live[waiting].clone();
    let current = pair.current(index);
    let previous = &pair.live[index];
    let mut context = previous.context;
    if lower == CLOSED {
        context.user = NetworkCapabilities::NONE;
    }
    let plan = SessionPlan::issue(
        pair.t.host.history,
        &current.policy,
        &current.facts,
        previous.binding,
        context,
        &current.status,
    )
    .expect("authority")
    .expect("restriction");
    assert_eq!(plan.next().action.stage, NetworkStage::Prepare(lower));
    issue(pair, index, &plan);
    let full = limits(pair.total);
    let half = full.map(|amount| amount / 2);
    assert_eq!(pair.aggregate(), (full, half));
    pair.turn(waiting, Restricted(blocked.settings()));
    assert_eq!(pair.live[waiting], blocked);

    let delayed = withhold(pair, index, &plan);
    assert_eq!(pair.aggregate(), (half, half));
    pair.turn(waiting, Restricted(blocked.settings()));
    assert_eq!(pair.live[waiting], blocked);
    assert!(!pair.current(waiting).status.settled);
    for _ in 0..2 {
        pair.turn(index, Ready(lower));
        assert_eq!(pair.live[index], plan.next().action);
        assert_eq!(
            pair.t.host.store.commit_session(&delayed),
            Err(StoreFailure::StalePlan)
        );
        assert_eq!(pair.aggregate(), (half, half));
    }
    delayed
}

#[test]
fn a_second_writer_cannot_expand_until_the_original_full_grant_is_visibly_smaller() {
    let full = routes(8, 65_536, 8_192);
    let half = routes(4, 32_768, 4_096);
    let mut pair = Pair::new(full, full);
    let original = pair.live[0].clone();
    let first = delayed_restriction(&mut pair, 0, half);
    let parent = pair.live[1].sequence;
    pair.turn(1, Ready(half));
    assert_eq!(pair.live[1].stage, NetworkStage::Activate(parent));
    assert_eq!(pair.aggregate(), (limits(full), limits(full)));
    let departed = pair.live[1].clone();
    for index in 0..2 {
        let key = pair.facts[index]
            .task
            .confirmed_selection()
            .expect("selected");
        let driver = pair.driver(index);
        assert!(driver.tracker_identity(&pair.live[index], key).is_ok());
        assert!(driver.tracker_identity(&pair.live[1 - index], key).is_err());
    }
    pair.configure(1, false);
    pair.turn(0, Restricted(half));
    let parent = pair.live[0].sequence;
    let second = delayed_restriction(&mut pair, 1, CLOSED);
    pair.turn(0, Ready(full));
    assert_eq!(pair.live[0].stage, NetworkStage::Activate(parent));
    for (index, old, proof) in [(0, original, first), (1, departed, second)] {
        let key = pair.facts[index]
            .task
            .confirmed_selection()
            .expect("selected");
        pair.driver(index).apply_network(&old);
        assert!(pair.driver(index).tracker_identity(&old, key).is_err());
        assert_eq!(
            pair.t.host.store.commit_session(&proof),
            Err(StoreFailure::StalePlan)
        );
        assert_eq!(pair.aggregate(), (limits(full), limits(full)));
    }
    pair.finish();
}

#[test]
fn a_switch_discards_an_unconfirmed_activation_and_reopens_with_bounded_shares() {
    let maximum = i32::MAX as u32;
    let rate = NetworkLimits::MAX_SESSION_RATE;
    let cap = ito_domain::TaskLimits::DEFAULT_CONNECTIONS;
    let mut pair = Pair::new(
        routes(2 * cap - 1, maximum, maximum),
        routes(cap, rate, rate),
    );
    let half = routes(cap - 1, maximum / 2, maximum / 2);
    let both = limits(half).map(|amount| amount * 2);
    pair.turn(0, Ready(half));
    let current = pair.current(1);
    let closed = observed(&pair.other, &pair.live[1], CLOSED);
    let plan = SessionPlan::activate(&current.facts, &current.status, &closed).expect("prepared");
    issue(&pair, 1, &plan);
    assert_eq!(pair.aggregate(), (limits(half), both));
    let delayed = withhold(&mut pair, 1, &plan);
    assert_eq!(pair.aggregate(), (both, both));
    pair.configure(2, true);
    assert_eq!(
        pair.t.host.store.commit_session(&delayed),
        Err(StoreFailure::StalePlan)
    );
    pair.turn(0, Restricted(CLOSED));
    assert_eq!(pair.aggregate(), (limits(half), limits(half)));
    pair.turn(1, Ready(CLOSED));
    assert_eq!(pair.aggregate(), ([0; 3], [0; 3]));
    pair.configure(2, false);
    pair.turn(0, Restricted(CLOSED));
    pair.turn(1, Prepared(CLOSED));
    pair.other.apply_network(&plan.next().action);
    assert_eq!(pair.aggregate(), ([0; 3], [0; 3]));
    pair.turn(0, Ready(half));
    pair.turn(1, Ready(half));
    assert_eq!(pair.aggregate(), (both, both));
    assert_eq!(
        pair.t.host.store.commit_session(&delayed),
        Err(StoreFailure::StalePlan)
    );
    pair.finish();
}
