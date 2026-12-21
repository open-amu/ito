//! Task identity, command ordering and retry history survive every transition.

mod control;
mod intent;
mod phase;
mod selection;
mod writers;

use super::DomainError::{
    AlreadyRemoved, NotReady, StaleExecution, UnexpectedAttempt, VersionExhausted,
};
use super::{BindingAction, Creation, Desired, DomainError, Download, Removal, Task};
use crate::{
    Attempt, Binding, BindingId, ControlVersion, CreateAttempt, ExecutionId, InstanceEpoch,
    InstanceId, OutputId, Revision, Session, SourceId, TaskId,
};

fn new_task() -> Task {
    Task::new(
        TaskId::new(1).expect("task"),
        ExecutionId::new(2).expect("execution"),
        Session {
            instance: InstanceId::new(3).expect("instance"),
            epoch: InstanceEpoch::new(4).expect("epoch"),
        },
        Download {
            source: SourceId::new(5).expect("source"),
            output: OutputId::new(6).expect("output"),
        },
    )
}

fn binding(task: &Task) -> Binding {
    Binding {
        attempt: CreateAttempt {
            execution: task.execution(),
            number: Attempt::new(1).expect("first attempt"),
        },
        id: BindingId::new(7).expect("binding"),
    }
}

fn remove(task: &Task) -> Result<(Task, Removal), DomainError> {
    task.remove(task.execution().task, task.control_version())
}

#[test]
fn removal_before_dispatch_makes_the_initial_create_ineligible() {
    let task = new_task();
    assert_eq!(task.execution().generation.get(), 1);
    assert_eq!(task.control_version().get(), 1);
    assert_eq!(task.revision().get(), 1);

    let (removed, action) = remove(&task).expect("first removal");
    assert_eq!(action, Removal::SupersedeCreate);
    assert_eq!(removed.creation(), Creation::Superseded);
    let evidence = binding(&task);
    assert_eq!(removed.dispatch(evidence.attempt), Err(NotReady));
    assert_eq!(removed.bind(evidence), Err(UnexpectedAttempt));
    assert_eq!(remove(&removed), Err(AlreadyRemoved));
    assert_eq!(task.desired(), Desired::Run);
    assert_eq!(task.creation(), Creation::Ready);
}

#[test]
fn lost_reply_and_removal_commute_without_allowing_redelivery() {
    let task = new_task();
    let evidence = binding(&task);
    let attempt = evidence.attempt;
    let sent = task.dispatch(attempt).expect("eligible");
    let (removed, action) = remove(&sent).expect("remove in flight");
    let late_loss = removed.mark_uncertain(attempt).expect("lost reply");
    let unknown = sent.mark_uncertain(attempt).expect("lost reply");
    let (early_loss, other_action) = remove(&unknown).expect("remove after loss");
    assert_eq!(late_loss, early_loss);
    assert_eq!(action, Removal::Reconcile(attempt));
    assert_eq!(action, other_action);
    assert_eq!(late_loss.dispatch(attempt), Err(NotReady));

    let (bound, action) = late_loss.bind(evidence).expect("matched delivery");
    assert_eq!(action, BindingAction::Stop(evidence.id));
    assert_eq!(bound.desired(), Desired::Removed);
    assert_eq!(bound.control_version().get(), 2);
    assert_eq!(bound.revision().get(), 5);
    assert_eq!(bound.bind(evidence), Err(UnexpectedAttempt));

    let (confirmed, action) = sent.bind(evidence).expect("reply before removal");
    assert_eq!(action, BindingAction::Keep(evidence.id));
    let (without_loss, stop) = remove(&confirmed).expect("remove bound task");
    assert_eq!(stop, Removal::Stop(evidence.id));
    assert_eq!(without_loss.revision().get(), 4);
    assert_eq!(without_loss.desired(), bound.desired());
    assert_eq!(without_loss.creation(), bound.creation());
    assert_eq!(without_loss.control_version(), bound.control_version());
}

#[test]
fn neither_timeout_nor_binding_can_cross_sessions() {
    let task = new_task();
    let mut stale = binding(&task);
    let sent = task.dispatch(stale.attempt).expect("eligible");
    stale.attempt.execution.session.epoch = InstanceEpoch::new(2).expect("prior epoch");
    assert_eq!(sent.mark_uncertain(stale.attempt), Err(StaleExecution));
    assert_eq!(sent.bind(stale), Err(StaleExecution));
}

#[test]
fn exhausted_control_version_rejects_removal_without_partial_changes() {
    let task = Task {
        control_version: ControlVersion::new(u64::MAX).expect("last version"),
        ..new_task()
    };
    assert_eq!(remove(&task), Err(VersionExhausted));
    assert_eq!(task.revision(), Revision::INITIAL);
    assert_eq!(task.desired(), Desired::Run);
    assert_eq!(task.creation(), Creation::Ready);
}

#[test]
fn delivery_changes_cannot_advance_an_exhausted_projection() {
    let task = new_task();
    let attempt = binding(&task).attempt;
    let sent = task.dispatch(attempt).expect("eligible");
    let ready = Task {
        revision: Revision::MAX,
        ..task
    };
    let dispatched = Task {
        revision: Revision::MAX,
        ..sent
    };

    assert_eq!(ready.dispatch(attempt), Err(VersionExhausted));
    assert_eq!(dispatched.mark_uncertain(attempt), Err(VersionExhausted));
}

#[test]
fn rebuilding_a_retry_keeps_the_recorded_revision_across_unrelated_changes() {
    use crate::{NonExecution, NonExecutionProof};
    let task = new_task();
    let first = binding(&task).attempt;
    let retry = CreateAttempt {
        number: Attempt::new(8).expect("sparse delivery numbers"),
        ..first
    };
    let ready = task
        .dispatch(first)
        .expect("first")
        .mark_uncertain(first)
        .expect("lost reply")
        .confirm_non_execution(NonExecution {
            attempt: first,
            proof: NonExecutionProof::CompleteInventory,
        })
        .expect("no writer");
    let changed = ready.next_revision().expect("independent change");
    let live = changed.dispatch(retry).expect("new delivery");
    assert_eq!(
        Task::rebuild_dispatch(task.download(), retry, live.revision()),
        Ok(live)
    );
    assert_eq!(
        Task::rebuild_dispatch(task.download(), first, Revision::INITIAL),
        Err(UnexpectedAttempt)
    );
    let last = Task::rebuild_dispatch(task.download(), retry, Revision::MAX)
        .expect("last representable revision");
    assert_eq!(last.mark_uncertain(retry), Err(VersionExhausted));
}
