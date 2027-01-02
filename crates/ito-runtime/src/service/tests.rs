//! A queued policy may be cancelled. An uncertain receipt still belongs
//! to the original request, even after its caller drops the reply.

mod deletion;

use super::*;
use crate::scheduler::{Capacity, Limits};
use ito_domain::{
    ControlVersion, Download, ExecutionId, InstanceEpoch, InstanceId, OutputId, Revision,
    SharingGoal, SharingPolicy, SourceId,
};
use ito_ports::{
    acceptance::{Authorization, ConfigureTask, OperationId, PrincipalId, WindowId},
    sharing::SharingIntent,
    store::{CommitPlan, ProfileId, StoreEpoch, Write},
};
use std::{
    num::NonZeroU64,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
};

struct Store {
    request: Request,
    task: Task,
    committed: Receipt,
    prepares: AtomicUsize,
    commits: AtomicUsize,
    revoked: AtomicBool,
}

fn setup() -> (Arc<Store>, Service<Store>) {
    let scope = Scope {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(2).expect("history"),
        principal: PrincipalId::new(3).expect("principal"),
        authorization: Authorization::new(4).expect("grant"),
    };
    let window = WindowId {
        history: scope.history(),
        serial: NonZeroU64::MIN,
    };
    let task = Task::new(
        TaskId::new(5).expect("task"),
        ExecutionId::new(6).expect("execution"),
        Session {
            instance: InstanceId::new(7).expect("instance"),
            epoch: InstanceEpoch::new(8).expect("session"),
        },
        Download {
            source: SourceId::new(9).expect("source"),
            output: OutputId::new(10).expect("output"),
        },
    );
    let edit = ConfigureTask {
        request: RequestId::new(11).expect("request"),
        task: task.execution().task,
        expected: task.control_version(),
        setting: ito_ports::acceptance::TaskSetting::Sharing(SharingIntent::new(
            &SharingPolicy::DuringDownload(SharingGoal::CONTINUOUS),
        )),
    };
    let request = Request {
        scope,
        window,
        command: Command::ConfigureTask(edit.clone()),
    };
    let committed = Receipt {
        request: edit.request,
        window,
        epoch: scope.epoch,
        operation: OperationId::new(12).expect("operation"),
        task: edit.task,
        control_version: ControlVersion::new(2).expect("next"),
        revision: Revision::new(2).expect("next"),
        sequence: NonZeroU64::MIN,
    };
    let store = Arc::new(Store {
        request,
        task,
        committed,
        prepares: AtomicUsize::new(0),
        commits: AtomicUsize::new(0),
        revoked: AtomicBool::new(false),
    });
    let limits = Limits::new(
        Capacity {
            messages: 2,
            bytes: 8192,
        },
        Capacity {
            messages: 1,
            bytes: 4096,
        },
        1,
    )
    .expect("one ordinary slot");
    let service = Service::per_task(store.clone(), &Scheduler::new(limits));
    (store, service)
}

impl AcceptanceStore for Store {
    fn prepare(&self, request: Request) -> Result<Admission, StoreFailure> {
        assert_eq!(request, self.request);
        self.prepares.fetch_add(1, SeqCst);
        if self.revoked.load(SeqCst) {
            return Err(StoreFailure::Unauthorized);
        }
        if self.commits.load(SeqCst) < 2 {
            return Ok(Admission::Intent(Some(self.task.clone())));
        }
        Ok(Admission::Replay(self.committed))
    }

    fn commit(&self, request: Request, plan: CommitPlan) -> Result<Receipt, StoreFailure> {
        assert_eq!(request, self.request);
        let Command::ConfigureTask(edit) = request.command else {
            panic!("wrong command")
        };
        assert_eq!(plan.expected(), Some(&self.task));
        assert_eq!(
            plan.write(),
            &Write::ConfigureTask(edit.request, edit.setting)
        );
        assert_eq!(plan.next().revision(), self.committed.revision);
        assert_eq!(
            plan.next().control_version(),
            self.committed.control_version
        );
        match self.commits.fetch_add(1, SeqCst) {
            0 => Err(StoreFailure::StalePlan),
            1 => Err(StoreFailure::OutcomeUnknown),
            _ => panic!("resubmitted an uncertain commit"),
        }
    }

    fn receipt(&self, _: Scope, _: RequestId) -> Result<Option<Receipt>, StoreFailure> {
        panic!("unexpected lookup")
    }

    fn task(&self, _: Scope, _: TaskId) -> Result<Option<Task>, StoreFailure> {
        panic!("unexpected lookup")
    }
}

#[test]
fn a_sharing_policy_retries_only_a_known_race_and_replays_under_current_authority() {
    let (store, service) = setup();
    let reply = service
        .enqueue(store.request.clone())
        .expect("queued")
        .run();
    assert_eq!(reply.result(), Err(StoreFailure::OutcomeUnknown.into()));
    assert_eq!(store.prepares.load(SeqCst), 2);
    assert_eq!(store.commits.load(SeqCst), 2);
    assert_eq!(
        service.enqueue(store.request.clone()).err(),
        Some(StoreFailure::Busy.into())
    );
    drop(reply);
    assert_eq!(service.submit(store.request.clone()), Ok(store.committed));
    store.revoked.store(true, SeqCst);
    assert_eq!(
        service.submit(store.request.clone()),
        Err(StoreFailure::Unauthorized.into())
    );
    assert_eq!(store.prepares.load(SeqCst), 4);
    assert_eq!(store.commits.load(SeqCst), 2);
    assert_eq!(service.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn cancelled_or_sealed_sharing_commands_return_every_byte_without_admission() {
    let (store, service) = setup();
    let pending = service.enqueue(store.request.clone()).expect("queued");
    let bytes = size_of::<Request>() + size_of::<Result<Receipt, ServiceError>>();
    assert_eq!(
        service.scheduler.usage(),
        Ok(Capacity { messages: 1, bytes })
    );
    drop(pending);
    let pending = service.enqueue(store.request.clone()).expect("returned");
    service.scheduler.seal().expect("shutdown");
    assert_eq!(pending.run().result(), Err(StoreFailure::Closed.into()));
    assert_eq!(
        service.submit(store.request.clone()),
        Err(StoreFailure::Closed.into())
    );
    assert_eq!(store.prepares.load(SeqCst), 0);
    assert_eq!(store.commits.load(SeqCst), 0);
    assert_eq!(service.scheduler.usage(), Ok(Capacity::default()));
}

#[test]
fn a_tracker_header_cannot_reserve_a_queued_slot_or_replay_without_its_batch() {
    use ito_ports::{acceptance::TaskSetting, sources::TrackerBatch};
    let (store, service) = setup();
    let before = service.scheduler.usage().expect("usage");
    for batch in [
        TrackerBatch::of(None),
        TrackerBatch::new(1, [1; 32]).expect("sealed"),
    ] {
        let mut request = store.request.clone();
        let Command::ConfigureTask(command) = &mut request.command else {
            unreachable!()
        };
        command.setting = TaskSetting::Trackers(batch);
        assert!(matches!(
            service.enqueue(request.clone()),
            Err(ServiceError::Storage(StoreFailure::InvalidPlan))
        ));
        assert_eq!(
            service.submit(request),
            Err(ServiceError::Storage(StoreFailure::InvalidPlan))
        );
    }
    assert_eq!(store.prepares.load(SeqCst), 0);
    assert_eq!(store.commits.load(SeqCst), 0);
    assert_eq!(service.scheduler.usage(), Ok(before));
}
