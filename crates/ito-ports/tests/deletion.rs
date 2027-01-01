//! Every answer belongs to one operation on one version of the exact object.

use ito_domain::{ExecutionId, TaskId};
use ito_ports::{
    deletion::{DeletionId, DeletionMember, DeletionPhase, DeletionPlan, DeletionRecord},
    store::{History, ProfileId, StoreEpoch},
};

fn record() -> DeletionRecord {
    DeletionRecord {
        history: History {
            profile: ProfileId::new(2).expect("profile"),
            epoch: StoreEpoch::new(3).expect("epoch"),
        },
        task: TaskId::new(4).expect("task"),
        execution: ExecutionId::new(5).expect("execution"),
        number: DeletionId::new(1).expect("number"),
        revision: 1,
        member: DeletionMember::Internal { index: 0 },
        phase: DeletionPhase::Pending,
    }
}

#[test]
fn every_action_requires_an_issued_phase_and_cannot_follow_a_terminal_result() {
    use DeletionPhase::*;
    assert!(DeletionId::new(0).is_none());
    let mut item = record();
    let phases = [
        Pending, Isolating, Isolated, Erasing, Removed, Skipped, Unknown,
    ];
    for phase in phases {
        item.phase = phase;
        let allowed: &[_] = match phase {
            Pending => &[Isolating, Skipped],
            Isolating => &[Isolated, Skipped, Pending],
            Isolated => &[Erasing, Skipped],
            Erasing => &[Removed, Unknown, Skipped, Isolated],
            Removed | Skipped | Unknown => &[],
        };
        for next in phases {
            let plan = DeletionPlan::cleanup(&item, next);
            assert_eq!(plan.is_ok(), allowed.contains(&next));
            if let Ok(plan) = plan {
                assert!(plan.matches(item.history, &item));
                assert_eq!(plan.next().phase, next);
                assert_eq!(plan.next().revision, 2);
                assert!(!plan.matches(item.history, plan.next()));
            }
            assert_eq!(item.phase, phase);
            assert_eq!(item.revision, 1);
        }
    }
}

#[test]
fn a_refusal_and_new_issue_cannot_authorize_the_first_answer_twice() {
    use DeletionPhase::*;
    let item = record();
    let first = DeletionPlan::cleanup(&item, Isolating).expect("issued");
    let reply = DeletionPlan::cleanup(first.next(), Isolated).expect("observed");
    let refused = DeletionPlan::cleanup(first.next(), Pending).expect("definite refusal");
    let second = DeletionPlan::cleanup(refused.next(), Isolating).expect("new grant");
    assert!(!reply.matches(item.history, second.next()));
    let restored = History {
        epoch: StoreEpoch::new(4).expect("new"),
        ..item.history
    };
    assert!(!reply.matches(restored, first.next()));
    let mut different = first.next().clone();
    different.member = DeletionMember::Internal { index: 1 };
    assert!(!reply.matches(item.history, &different));
    for revision in [0, u64::MAX] {
        different.revision = revision;
        assert!(DeletionPlan::cleanup(&different, Isolated).is_err());
    }
}
