//! Order and picker changes need a new observation, never a second
//! activation or an interruption of an unchanged, authorized range.

use super::*;
use ito_ports::files::FilePreference;

fn edited(view: &DeliverySnapshot) -> DeliverySnapshot {
    let mut next = view.clone();
    let before = &view.task;
    next.task = before
        .configure_task(before.execution().task, before.control_version())
        .expect("command");
    next.transfer.continuous_from = Some(
        view.transfer
            .continuous_from
            .unwrap_or(before.control_version()),
    );
    next
}

#[test]
fn a_continuous_edit_keeps_only_the_published_route_and_requires_a_new_reply() {
    let view = facts(live_tasks()[3].clone());
    let (_, reply) = pending(&view);
    let live =
        SessionPlan::activate(&view, &published(reply.action.clone()), &reply).expect("activate");
    let old = live.next().action.clone();
    let status = published(old.clone());
    let stale = NetworkReadback {
        actual: old.settings(),
        action: old.clone(),
        ..reply
    };
    let one = edited(&view);
    let mut two = edited(&one);
    two.transfer.first = FilePreference::from_bytes([1; 32]);
    for next in [&one, &two] {
        let plan = issue(next, &status);
        let current = &plan.next().action;
        assert_eq!(current.stage, NetworkStage::Prepare(old.settings()));
        assert!(!current.needs_activation());
        assert_ne!(current.sequence, old.sequence);
        assert!(!stale.matches(current));
        let issued = NetworkStatus {
            latest: Some(plan.next().clone()),
            last_issued: Some(current.sequence),
            ..status.clone()
        };
        assert!(SessionPlan::confirm(history(), &policy(), next, &issued, &stale).is_err());
        for phase in [
            NetworkPhase::Pending,
            NetworkPhase::Unverified,
            NetworkPhase::Confirmed,
        ] {
            let mut unproved = status.clone();
            unproved.latest.as_mut().expect("record").phase = phase;
            if phase == NetworkPhase::Confirmed {
                unproved.published = None;
            }
            assert_eq!(
                issue(next, &unproved).next().action.settings(),
                NetworkSettings::CLOSED
            );
        }
    }
    two.transfer.continuous_from = Some(one.task.control_version());
    assert_eq!(
        issue(&two, &status).next().action.settings(),
        NetworkSettings::CLOSED
    );
    two.transfer.continuous_from = Some(view.task.control_version());
    two.transfer.limits = ito_domain::TaskLimits::new(Some(1), Some(1), Some(1)).expect("lower");
    assert_eq!(
        issue(&two, &status).next().action.settings(),
        NetworkSettings::CLOSED
    );
    let middle = published(issue(&one, &status).next().action.clone());
    two.transfer.limits = Default::default();
    assert_eq!(
        issue(&two, &middle).next().action.settings(),
        old.settings()
    );
}
