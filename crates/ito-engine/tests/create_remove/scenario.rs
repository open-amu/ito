//! Keep the execution and claim fixed so only the order of removal and delivery varies.

use ito_domain::{
    Attempt, Binding, BindingId, CreateAttempt, Download, ExecutionId, InstanceEpoch, InstanceId,
    OutputId, RequestId, Session, SourceId, Task, TaskId,
};
use ito_engine::{plan_create, plan_dispatch, reconcile_create};
use ito_ports::{
    acceptance::{Assignment, Create, Remove},
    delivery::CreateEvidence,
    store::{Claim, CommitPlan, Write},
};

pub(super) struct Scenario {
    pub(super) ready: Task,
    pub(super) remove: Remove,
    pub(super) binding: Binding,
}

impl Scenario {
    pub(super) fn create() -> Self {
        let command = Create {
            request: RequestId::new(10).expect("create request"),
            download: Download {
                source: SourceId::new(1).expect("source"),
                output: OutputId::new(2).expect("output"),
            },
        };
        let assignment = Assignment {
            task: TaskId::new(3).expect("task"),
            execution: ExecutionId::new(4).expect("execution"),
            session: Session {
                instance: InstanceId::new(5).expect("instance"),
                epoch: InstanceEpoch::new(6).expect("epoch"),
            },
        };
        let free = Claim::Free(command.download.output);
        let create = plan_create(command, assignment, None, free).expect("unused slot");
        assert!(create.matches(None, free));
        assert_eq!(create.write(), &Write::Create(command.request, None));

        let ready = create.next();
        let remove = Remove {
            request: RequestId::new(11).expect("remove request"),
            task: assignment.task,
            expected: ready.control_version(),
        };
        let binding = Binding {
            attempt: CreateAttempt {
                execution: ready.execution(),
                number: Attempt::new(1).expect("first delivery"),
            },
            id: BindingId::new(7).expect("binding"),
        };
        Self {
            ready: ready.clone(),
            remove,
            binding,
        }
    }

    pub(super) fn dispatch(&self) -> CommitPlan {
        let claim = Claim::held_by(&self.ready);
        let plan = plan_dispatch(&self.ready, self.binding.attempt, claim, None).expect("ready");
        assert!(plan.matches(Some(&self.ready), claim));
        assert_eq!(plan.write(), &Write::Dispatch(self.binding.attempt));
        plan
    }
}

pub(super) fn observe(task: &Task, evidence: CreateEvidence) -> CommitPlan {
    let plan = reconcile_create(task, evidence)
        .expect("correlated")
        .expect("new evidence");
    assert!(plan.matches(Some(task), Claim::held_by(task)));
    plan
}
