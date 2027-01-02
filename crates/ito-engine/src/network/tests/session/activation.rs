//! Only a current observation of the staged intersection can advance
//! an eligible writer, even when the final requested limits never change.

mod continuous;

use super::*;
use ito_ports::network::NetworkStage;

fn published(action: NetworkAction) -> NetworkStatus {
    NetworkStatus {
        published: Some(action.sequence),
        last_issued: Some(action.sequence),
        settled: true,
        other_bindings: OtherBindings::Confirmed,
        latest: Some(ito_ports::network::NetworkRecord {
            action,
            phase: NetworkPhase::Confirmed,
            overlap: NetworkSettings::CLOSED,
        }),
    }
}

#[test]
fn activation_requires_both_a_fresh_readback_and_a_complete_group_at_commit() {
    let view = facts(live_tasks()[3].clone());
    let (_, reply) = pending(&view);
    let first = &reply.action;
    assert_eq!(first.settings(), NetworkSettings::CLOSED);
    assert_ne!(first.effective().settings(), first.settings());
    let status = published(first.clone());
    let plan = SessionPlan::activate(&view, &status, &reply).expect("fresh grant");
    let next = &plan.next().action;
    assert_eq!(next.stage, NetworkStage::Activate(first.sequence));
    assert!(next.sequence > first.sequence);
    assert_eq!(next.settings(), policy().settings());
    assert!(!reply.matches(next));
    assert!(plan.matches(history(), &policy(), &view, &status));
    let mut stale = reply.clone();
    stale.actual = policy().settings();
    assert!(SessionPlan::activate(&view, &status, &stale).is_err());

    let mut incomplete = status.clone();
    incomplete.settled = false;
    let mut changed = status.clone();
    changed.last_issued = Some(next.sequence);
    let mut unpublished = status.clone();
    unpublished.published = None;
    let mut lost_peer = status.clone();
    lost_peer.other_bindings = OtherBindings::Unverified;
    let mut joined = status.clone();
    joined.other_bindings = OtherBindings::Waiting;
    for other in [incomplete, changed, unpublished, lost_peer, joined] {
        assert!(SessionPlan::activate(&view, &other, &reply).is_err());
        assert!(!plan.matches(history(), &policy(), &view, &other));
        assert_eq!(
            progress(first, &other, Some(&reply)),
            Some(NetworkProgress::Restricted(other.published_settings()))
        );
    }

    let active = published(next.clone());
    let actual = NetworkReadback {
        action: next.clone(),
        actual: next.settings(),
        ..reply
    };
    assert!(SessionPlan::activate(&view, &active, &actual).is_err());
    assert_eq!(
        progress(next, &active, Some(&actual)),
        Some(NetworkProgress::Ready(actual.actual))
    );
}

#[test]
fn a_new_direct_origin_needs_a_barrier_even_if_the_transport_mask_did_not_change() {
    let view = facts(live_tasks()[3].clone());
    let (_, reply) = pending(&view);
    let mut old = reply.action;
    old.context.privacy = SourcePrivacy::Unknown;
    old.stage = NetworkStage::Activate(old.sequence);
    old.sequence = NetworkSequence::new(2).expect("prior activation");
    let previous = published(old);
    for privacy in [SourcePrivacy::DeclaredPublic, SourcePrivacy::Public] {
        let requested = NetworkContext {
            privacy,
            ..context()
        };
        let plan = SessionPlan::issue(history(), &policy(), &view, binding(), requested, &previous)
            .expect("source evidence")
            .expect("changed");
        assert_eq!(
            plan.next().action.effective().settings(),
            previous.published_settings()
        );
        assert_eq!(plan.next().action.settings(), NetworkSettings::CLOSED);
        assert!(plan.next().action.needs_activation());
    }
}

#[test]
fn a_proven_fence_on_an_active_session_requires_fresh_preparation() {
    let view = facts(live_tasks()[3].clone());
    let (_, reply) = pending(&view);
    let status = published(reply.action.clone());
    let plan = SessionPlan::activate(&view, &status, &reply).expect("activate");
    let action = plan.next().action.clone();
    let current = published(action.clone());
    let proof = NetworkInspection::Fenced(action.clone());
    let restart = SessionPlan::replace_fenced(&view, &current, &proof).expect("fresh preparation");
    assert!(restart.next().action.sequence > action.sequence);
    assert_eq!(
        restart.next().action.stage,
        NetworkStage::Prepare(NetworkSettings::CLOSED)
    );
    assert!(restart.next().action.needs_activation());
}

#[test]
fn a_historical_send_has_no_publishable_range_even_with_an_old_confirmation() {
    let view = facts(live_tasks()[3].clone());
    let (_, reply) = pending(&view);
    let previous = published(reply.action.clone());
    let activation = SessionPlan::activate(&view, &previous, &reply).expect("original");
    let active = &activation.next().action;
    let physical = active.settings();
    assert_ne!(physical, NetworkSettings::CLOSED);
    for stage in [
        NetworkStage::HistoricalPreparation(physical),
        NetworkStage::HistoricalActivation(reply.action.sequence, physical),
    ] {
        let old = NetworkAction {
            stage,
            ..active.clone()
        };
        let mut status = published(old.clone());
        assert_eq!(old.settings(), physical);
        assert!(!status.covers(&old));
        assert_eq!(status.published_settings(), NetworkSettings::CLOSED);
        let record = status.latest.as_mut().expect("latest");
        record.phase = NetworkPhase::Pending;
        record.overlap = physical;
        assert_eq!(status.published_settings(), NetworkSettings::CLOSED);
        assert_eq!(
            progress(&old, &status, None),
            Some(NetworkProgress::Pending(NetworkSettings::CLOSED))
        );
    }
}
