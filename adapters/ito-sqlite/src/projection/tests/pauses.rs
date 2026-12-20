//! An intent or a forged pause bit cannot replace an observation. A verified
//! backup survey is independently allowed to establish a new baseline.

use super::*;
use ito_domain::ControlEffect;
use ito_ports::acceptance::Pause;

fn pending_pause(db: &Connection) -> (Task, Binding) {
    let (sent, attempt) = dispatch(db, &initial(db), 1);
    let writer = Binding {
        attempt,
        id: BindingId::new(8).expect("writer"),
    };
    let bound = persist(db, CommitPlan::bind(&sent, writer).expect("bind"));
    let command = Pause {
        request: RequestId::new(2).expect("request"),
        task: sent.execution().task,
        expected: bound.control_version(),
    };
    let pending = persist(db, CommitPlan::pause(&bound, command).expect("pause"));
    assert_eq!(pending.binding_action(writer), Some(ControlEffect::Pause));
    (pending, writer)
}

#[test]
#[ignore = "Run explicitly against the original reader before enforcing observation counts"]
fn a_forged_pause_cannot_silence_a_pending_control() {
    let db = fixture();
    let (pending, writer) = pending_pause(&db);
    let task_id = writer.attempt.execution.task;
    db.execute("UPDATE bindings SET paused=1", [])
        .expect("flip one bit");
    let rebuilt = task(&db, task_id);
    assert!(
        matches!(rebuilt, Err(StoreError::Corrupt)),
        "unexpected rebuild: {rebuilt:?}"
    );
    assert_eq!(
        claim(&db, pending.download().output).expect("ownership"),
        Claim::held_by(&pending)
    );
}

#[test]
fn a_verified_survey_can_confirm_pause_without_a_local_control_reply() {
    let db = fixture();
    let (pending, writer) = pending_pause(&db);
    let held = persist(
        &db,
        CommitPlan::restore_hold(&pending)
            .expect("hold")
            .expect("new hold"),
    );
    assert_eq!(held.writers().binding_paused(writer), None);
    let verified = persist(
        &db,
        CommitPlan::restore_verified(&held, &[writer]).expect("survey"),
    );
    assert_eq!(verified.writers().binding_paused(writer), Some(true));
    assert_eq!(verified.binding_action(writer), None);
    assert_eq!(verified.revision().get(), pending.revision().get() + 2);
}

#[test]
#[ignore = "Run explicitly before enforcing the pause observation baseline"]
fn erasing_a_confirmed_pause_requires_an_observed_resume() {
    let db = fixture();
    let (pending, writer) = pending_pause(&db);
    let paused = persist(
        &db,
        CommitPlan::observed_pause(&pending, writer, true).expect("pause reply"),
    );
    assert!(paused.writers().all_paused());
    assert_eq!(paused.binding_action(writer), None);
    db.execute("UPDATE bindings SET paused=0", [])
        .expect("erase confirmation");
    let rebuilt = task(&db, writer.attempt.execution.task);
    assert!(
        matches!(rebuilt, Err(StoreError::Corrupt)),
        "unexpected missing pause: {rebuilt:?}"
    );
}
