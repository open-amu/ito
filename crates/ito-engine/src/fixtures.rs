//! Shared inputs for decision tables. No mutable test store or runtime.

use ito_domain::{
    Attempt, Binding, BindingId, ControlVersion, CreateAttempt, Download, ExecutionId,
    InstanceEpoch, InstanceId, OutputId, RequestId, Session, SourceId, Task, TaskId,
};
use ito_ports::acceptance::{Assignment, Create, Remove};

pub(crate) const CREATE: Create = Create {
    request: RequestId::new(1).expect("create request"),
    download: Download {
        source: SourceId::new(7).expect("source"),
        output: OutputId::new(8).expect("output"),
    },
};

pub(crate) const ASSIGNMENT: Assignment = Assignment {
    task: TaskId::new(41).expect("task"),
    execution: ExecutionId::new(9).expect("execution"),
    session: Session {
        instance: InstanceId::new(3).expect("instance"),
        epoch: InstanceEpoch::new(2).expect("epoch"),
    },
};

pub(crate) const REMOVE: Remove = Remove {
    request: RequestId::new(2).expect("remove request"),
    task: ASSIGNMENT.task,
    expected: ControlVersion::INITIAL,
};

pub(crate) fn ready() -> Task {
    Task::new(
        ASSIGNMENT.task,
        ASSIGNMENT.execution,
        ASSIGNMENT.session,
        CREATE.download,
    )
}

pub(crate) fn binding() -> Binding {
    Binding {
        attempt: CreateAttempt {
            execution: ready().execution(),
            number: Attempt::new(1).expect("attempt"),
        },
        id: BindingId::new(42).expect("binding"),
    }
}

pub(crate) fn dispatched() -> Task {
    ready().dispatch(binding().attempt).expect("ready")
}

// Exercise both intent commands against the same live delivery histories.
pub(crate) fn live_tasks() -> [Task; 7] {
    use ito_domain::{CreateOutcome, CreateRejection, RejectionCode};

    let writer = binding();
    let sent = dispatched();
    let uncertain = sent.mark_uncertain(writer.attempt).expect("lost reply");
    let bound = sent.bind(writer).expect("binding").0;
    let rejected = sent
        .reject_create(CreateRejection {
            attempt: writer.attempt,
            reason: RejectionCode::new(5).expect("reason"),
        })
        .expect("rejected");
    let conflict = bound
        .compare_create_outcome(
            writer.attempt,
            CreateOutcome::Bound(BindingId::new(43).expect("another writer")),
        )
        .expect("same attempt")
        .expect("conflicting writers")
        .0;
    let inherited = ready().freeze_after_restore().expect("backup hold");
    [
        ready(),
        sent,
        uncertain,
        bound,
        rejected,
        conflict,
        inherited,
    ]
}
