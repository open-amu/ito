//! A send must win the profile sequence. A confirmation only needs the
//! same binding and unchanged authority, even if another writer sent first.

mod activation;

use super::*;
use ito_ports::network::{
    NetworkInspection, NetworkPhase, NetworkReadback, NetworkSequence, NetworkStatus,
    OtherBindings, SessionPlan,
};

fn empty() -> NetworkStatus {
    NetworkStatus {
        latest: None,
        published: None,
        last_issued: None,
        settled: false,
        other_bindings: OtherBindings::Confirmed,
    }
}

fn issue(view: &DeliverySnapshot, status: &NetworkStatus) -> SessionPlan {
    plan_session(history(), &policy(), view, binding(), context(), status)
        .expect("current authority")
        .expect("first send")
}

fn pending(view: &DeliverySnapshot) -> (NetworkStatus, NetworkReadback) {
    let plan = issue(view, &empty());
    let action = plan.next().action.clone();
    let status = NetworkStatus {
        latest: Some(plan.next().clone()),
        last_issued: Some(action.sequence),
        ..empty()
    };
    let reply = NetworkReadback {
        actual: action.settings(),
        action,
        listening: false,
        dht_authorized: false,
        port_mapping: false,
        connections: Default::default(),
    };
    (status, reply)
}

#[test]
fn issuance_compares_the_frontier_but_an_unrelated_send_does_not_invalidate_a_receipt() {
    let view = facts(live_tasks()[3].clone());
    let plan = issue(&view, &empty());
    assert!(plan.matches(history(), &policy(), &view, &empty()));
    let (mut state, reply) = pending(&view);
    assert_eq!(reply.action.sequence.get(), 1);
    assert!(!plan.matches(history(), &policy(), &view, &state));
    let confirm =
        SessionPlan::confirm(history(), &policy(), &view, &state, &reply).expect("new observation");
    state.last_issued = NetworkSequence::new(2);
    assert!(confirm.matches(history(), &policy(), &view, &state));
    assert!(!confirm.matches(history(), &NetworkPolicy::initial(), &view, &state));
    let mut stale = view.clone();
    stale.claim = Claim::Unknown;
    assert!(!confirm.matches(history(), &policy(), &stale, &state));
    state.latest = Some(confirm.next().clone());
    assert!(!confirm.matches(history(), &policy(), &view, &state));
    assert!(SessionPlan::confirm(history(), &policy(), &view, &state, &reply).is_err());
}

#[test]
fn an_exhausted_sequence_permits_inspection_and_confirmation_but_never_wraps() {
    let view = facts(live_tasks()[3].clone());
    let max = i64::MAX as u64;
    assert!(NetworkSequence::new(max + 1).is_none());
    let mut state = NetworkStatus {
        last_issued: NetworkSequence::new(max - 1),
        ..empty()
    };
    let last = issue(&view, &state);
    assert_eq!(last.next().action.sequence.get(), max);
    state.last_issued = NetworkSequence::new(max);
    assert_eq!(
        plan_session(history(), &policy(), &view, binding(), context(), &state),
        Err(DomainError::VersionExhausted.into())
    );
    state.latest = Some(last.next().clone());
    assert_eq!(
        plan_session(history(), &policy(), &view, binding(), context(), &state),
        Ok(None)
    );
    let (_, mut reply) = pending(&view);
    reply.action = last.next().action.clone();
    assert!(SessionPlan::confirm(history(), &policy(), &view, &state, &reply).is_ok());
    assert_eq!(
        SessionPlan::replace_fenced(&view, &state, &NetworkInspection::Fenced(reply.action)),
        Err(DomainError::VersionExhausted)
    );
}

#[test]
fn only_a_matching_irrevocable_fence_can_replace_an_identical_request() {
    let view = facts(live_tasks()[3].clone());
    let (state, reply) = pending(&view);
    for phase in [
        NetworkPhase::Pending,
        NetworkPhase::Confirmed,
        NetworkPhase::Unverified,
    ] {
        let mut state = state.clone();
        state.latest.as_mut().expect("assignment").phase = phase;
        for other in [
            NetworkInspection::Pending,
            NetworkInspection::Observed(reply.clone()),
        ] {
            assert_eq!(
                SessionPlan::replace_fenced(&view, &state, &other),
                Err(DomainError::NotReady)
            );
        }
        let mut old = reply.action.clone();
        old.sequence = NetworkSequence::new(2).expect("different assignment");
        assert_eq!(
            SessionPlan::replace_fenced(&view, &state, &NetworkInspection::Fenced(old)),
            Err(DomainError::StaleExecution)
        );
        let fence = NetworkInspection::Fenced(reply.action.clone());
        let fresh = SessionPlan::replace_fenced(&view, &state, &fence).expect("fence");
        assert_eq!(fresh.next().phase, NetworkPhase::Pending);
        assert_eq!(fresh.next().overlap, NetworkSettings::CLOSED);
        assert_eq!(fresh.next().action.sequence.get(), 2);
        assert!(fresh.matches(history(), &policy(), &view, &state));
        state.last_issued = NetworkSequence::new(3);
        assert!(!fresh.matches(history(), &policy(), &view, &state));
    }
}

#[test]
fn a_withdrawal_without_metadata_cannot_reopen_a_private_listener() {
    let view = facts(live_tasks()[3].clone());
    let settings = NetworkSettings::new(
        [NetworkCapability::Listen].into(),
        NetworkLimits::new(Some(2), Some(1024), Some(1024)).expect("limits"),
    )
    .expect("listener");
    let policy = plan_configure(history(), &policy(), settings, NetworkConditions::default())
        .expect("configure")
        .expect("changed");
    let private = NetworkContext {
        privacy: SourcePrivacy::Private,
        ..context()
    };
    let listener = plan_session(
        history(),
        policy.next(),
        &view,
        binding(),
        private,
        &empty(),
    )
    .expect("verified")
    .expect("issue");
    assert_eq!(listener.next().action.effective().settings(), settings);
    let state = NetworkStatus {
        last_issued: Some(listener.next().action.sequence),
        latest: Some(listener.next().clone()),
        ..empty()
    };
    for privacy in [SourcePrivacy::Unknown, SourcePrivacy::DeclaredPublic] {
        let closed = plan_session(
            history(),
            policy.next(),
            &view,
            binding(),
            NetworkContext {
                privacy,
                ..context()
            },
            &state,
        )
        .expect("withdraw")
        .expect("change");
        let action = &closed.next().action;
        assert_eq!(action.context.privacy, SourcePrivacy::Private);
        assert_eq!(action.effective().settings(), NetworkSettings::CLOSED);
    }
}

#[test]
fn a_writer_cannot_accept_the_uncapped_or_old_preference_echo() {
    use ito_domain::TaskLimits;
    use ito_ports::files::FilePreference;
    let mut view = facts(live_tasks()[3].clone());
    let original = issue(&view, &empty());
    view.transfer.limits = TaskLimits::new(None, Some(111), Some(222)).expect("rates");
    let plan = issue(&view, &empty());
    let bound = NetworkLimits::new(Some(1), Some(111), Some(222));
    let inspect = assess(history(), &policy(), &view, binding(), context()).expect("authorized");
    assert_eq!(inspect.effective().settings().limits(), bound);
    let action = &plan.next().action;
    assert_eq!(action.effective().settings().limits(), bound);
    assert_eq!(action.binding, original.next().action.binding);
    assert!(!original.next().action.permitted(&view));
    assert!(!original.matches(history(), &policy(), &view, &empty()));
    let (state, reply) = pending(&view);
    view.transfer.first = FilePreference::from_bytes([1; 32]);
    assert!(!action.permitted(&view));
    assert!(!plan.matches(history(), &policy(), &view, &empty()));
    assert!(SessionPlan::confirm(history(), &policy(), &view, &state, &reply).is_err());
}
