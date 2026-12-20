//! A writer disproving a completed release must be stopped without taking
//! the replacement owner's claim. Reopening cannot forget this obligation.

use super::*;
use ito_contracts::Offline;
use ito_domain::{ControlEffect, Creation, Desired, NonExecution, NonExecutionProof};
use ito_ports::{
    control::{Action, ActionKind, Child, ControlDriver, Outcome, Progress, Report},
    delivery::CreateEvidence,
};
use std::num::NonZeroU64;

struct Stop(Binding);

impl ito_ports::session::DriverSession for Stop {
    fn session(&self) -> Session {
        self.0.attempt.execution.session
    }
}

impl ControlDriver for Stop {
    fn control(&self, action: Action, _: ito_ports::control::StopPageRequest) -> Report {
        assert_eq!(action.kind, ActionKind::Stop);
        assert_eq!(action.binding, self.0);
        Report {
            action,
            outcome: Outcome::stopping(vec![Child {
                lifetime: self.0.id,
                native: NonZeroU64::MIN,
                stopped: true,
                closed: true,
                detached: true,
            }]),
        }
    }
    fn inspect_control(&self, _: Action, _: ito_ports::control::StopPageRequest) -> Report {
        panic!("no outstanding stop")
    }
}

#[test]
fn a_real_writer_after_release_blocks_the_successor_and_retains_its_own_stop() {
    check_late_first_writer(1);
}

#[test]
fn a_historical_writer_after_release_keeps_the_latest_attempt_superseded_across_restart() {
    check_late_first_writer(2);
}

fn check_late_first_writer(last_attempt: u64) {
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let original = host
        .service
        .submit(client.create(1, 2, 3))
        .expect("accept")
        .task;
    let mut ready = host.snapshot(client.scope, original);
    let first = attempt(ready.execution(), 1);
    for number in 1..=last_attempt {
        let (sent, key) = host.dispatch(&ready, number);
        let lost = host.observe(&sent, CreateEvidence::OutcomeUnknown(key));
        ready = host.observe(
            &lost,
            CreateEvidence::NotApplied(NonExecution {
                attempt: key,
                proof: NonExecutionProof::CompleteInventory,
            }),
        );
    }
    host.service
        .submit(client.remove(2, original, ready.control_version()))
        .expect("remove");
    assert!(host.recovery(&Offline).release(original).expect("release"));
    let new = host
        .service
        .submit(client.create(3, 4, 3))
        .expect("replacement")
        .task;
    let successor = host.snapshot(client.scope, new);
    let dispatch = CommitPlan::dispatch(&successor, attempt(successor.execution(), 1))
        .expect("eligible before discovery");
    let writer = live(first, 99, 3).binding;
    assert!(
        host.delivery(&Offline)
            .observe(CreateEvidence::Bound(writer))
            .expect("late writer")
    );
    let conflict = host.snapshot(client.scope, original);
    assert!(conflict.is_released() && conflict.is_frozen());
    assert_eq!(conflict.desired(), Desired::Removed);
    assert_eq!(conflict.last_attempt(), ready.last_attempt());
    assert_eq!(conflict.binding_action(writer), Some(ControlEffect::Stop));
    let recheck = if last_attempt == 1 {
        assert_eq!(conflict.writers().quarantined(), &[writer.id]);
        assert!(conflict.writers().historical().is_empty());
        vec![first]
    } else {
        assert_eq!(conflict.creation(), Creation::Superseded);
        assert_eq!(conflict.writers().historical(), &[writer]);
        assert!(conflict.writers().quarantined().is_empty());
        vec![first, attempt(first.execution, last_attempt)]
    };
    assert_eq!(db.stops(), vec![99]);
    assert!(matches!(
        host.store.commit_transition(host.history, dispatch.clone()),
        Err(StoreError::RecoveryRequired)
    ));
    assert!(
        !host
            .recovery(&Survey(Some(inventory(&host))))
            .verify_restore()
            .expect("still open")
    );
    host.close();

    let host = db.reopen();
    assert_eq!(host.snapshot(client.scope, original), conflict);
    assert_eq!(host.snapshot(client.scope, new), successor);
    assert_eq!(host.delivery(&Offline).pending(original), Ok(recheck));
    assert_eq!(
        host.controls(&Stop(writer)).drive(writer),
        Ok(Progress::Drained)
    );
    assert_eq!(
        host.controls(&Stop(writer)).drive(writer),
        Ok(Progress::Idle)
    );
    assert_eq!(db.totals().claims, 1);
    let released = host
        .store
        .delivery_snapshot(host.history, original)
        .expect("read")
        .expect("tombstone");
    assert_eq!(released.claim, Claim::held_by(&successor));
    assert!(
        host.recovery(&Survey(Some(inventory(&host))))
            .verify_restore()
            .expect("independent survey")
    );
    assert!(
        !host
            .delivery(&Offline)
            .observe(CreateEvidence::Bound(writer))
            .expect("duplicate")
    );
    host.store
        .commit_transition(host.history, dispatch)
        .expect("safe after stop and verification");
}

#[test]
fn negative_evidence_about_a_drained_writer_cannot_close_the_profile_again() {
    use ito_domain::{CreateOutcome, RejectionCode};
    let db = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let first = host.service.submit(client.create(1, 2, 3)).expect("first");
    let (sent, key) = host.dispatch(&host.snapshot(client.scope, first.task), 1);
    let writer = live(key, 9, 3).binding;
    host.observe(&sent, CreateEvidence::Bound(writer));
    host.service
        .submit(client.remove(2, first.task, first.control_version))
        .expect("remove");
    assert_eq!(
        host.controls(&Stop(writer)).drive(writer),
        Ok(Progress::Drained)
    );
    assert!(
        host.recovery(&Offline)
            .release(first.task)
            .expect("release")
    );
    let drained = host.snapshot(client.scope, first.task);
    let second = host
        .service
        .submit(client.create(3, 4, 3))
        .expect("replacement");
    let claim = Claim::held_by(&host.snapshot(client.scope, second.task));
    let before = db.totals();
    for evidence in [
        CreateOutcome::Rejected(RejectionCode::new(7).expect("reason")),
        CreateOutcome::NotApplied(NonExecutionProof::CompleteInventory),
    ] {
        let plan = CommitPlan::compare_create_outcome(&drained, key, evidence)
            .expect("compare")
            .expect("conflict");
        assert_eq!(plan.stop_targets().collect::<Vec<_>>(), [writer.id]);
        // Absence without a ticket fails at the entry point. An admissible
        // rejection still fails the tombstone's independent claim check.
        let result = host.store.commit_transition(host.history, plan.clone());
        assert!(matches!(
            (evidence, result),
            (CreateOutcome::Rejected(_), Err(StoreError::StalePlan))
                | (CreateOutcome::NotApplied(_), Err(StoreError::InvalidPlan))
        ));
        assert!(!plan.matches(Some(&drained), claim));
        assert!(!plan.matches(Some(&drained), Claim::Free(drained.download().output)));
        assert_eq!(host.store.recovery_watermark(host.history), Ok(None));
        assert_eq!(host.snapshot(client.scope, first.task), drained);
        assert_eq!(db.totals(), before);
    }
    let other = live(key, 10, 3).binding;
    assert!(
        host.delivery(&Offline)
            .observe(CreateEvidence::Bound(other))
            .expect("additional writer")
    );
    assert_eq!(
        host.store.recovery_watermark(host.history).expect("closed"),
        Some(before.events + 1)
    );
    assert_eq!(db.stops(), [9, 10]);
}
