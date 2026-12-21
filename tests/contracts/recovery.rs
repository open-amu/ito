//! An empty backup can have surviving writers. The profile barrier and
//! individual task holds must be verified in the same transaction.

#[path = "recovery/holds.rs"]
mod holds;
#[path = "recovery/late_writer.rs"]
mod late_writer;
#[path = "recovery/phases.rs"]
mod phases;
#[path = "recovery/release.rs"]
mod release;

use ito_contracts::{Database, Host, Offline, writer};
use ito_domain::{
    Attempt, Binding, BindingId, CreateAttempt, Execution, ExecutionId, Generation, OutputId,
    Session, TaskId,
};
use ito_ports::{
    acceptance::EngineService,
    delivery::DeliveryStore,
    recovery::{LiveWriter, ProfileInventory, RecoveryStore, RecoverySurvey},
    store::{Claim, CommitPlan, History, StoreFailure},
};
use ito_runtime::WorkerError;
use ito_sqlite::StoreError;

struct Survey(Option<ProfileInventory>);

impl RecoverySurvey for Survey {
    fn survey(&self, _: History) -> Option<ProfileInventory> {
        self.0.clone()
    }
}

fn inventory(host: &Host) -> ProfileInventory {
    ProfileInventory {
        history: host.history,
        sessions: vec![host.session],
        writers: vec![],
    }
}

fn attempt(execution: Execution, number: u64) -> CreateAttempt {
    CreateAttempt {
        execution,
        number: Attempt::new(number).expect("delivery number"),
    }
}

fn live(attempt: CreateAttempt, id: u64, output: u64) -> LiveWriter {
    LiveWriter {
        binding: Binding {
            attempt,
            id: BindingId::new(id).expect("binding"),
        },
        output: OutputId::new(output).expect("output"),
        paused: false,
        payloads: ito_ports::recovery::PayloadCustody::Detached,
    }
}

fn foreign(session: Session) -> LiveWriter {
    let missing = Execution {
        task: TaskId::new(777).expect("lost task"),
        id: ExecutionId::new(777).expect("execution"),
        session,
        generation: Generation::new(1).expect("generation"),
    };
    live(attempt(missing, 1), 9, 3)
}

#[test]
fn an_empty_backup_also_blocks_new_executions_until_a_complete_inventory() {
    let original = Database::temporary();
    let backup = Database::temporary();
    let host = original.create();
    host.store.backup(&backup.path()).expect("empty backup");
    host.close();
    let host = backup.restore();
    let client = host.client(1);
    let id = host
        .service
        .submit(client.create(1, 2, 3))
        .expect("new intent")
        .task;
    let task = host.snapshot(client.scope, id);
    assert!(!task.is_frozen());
    let plan =
        CommitPlan::dispatch(&task, attempt(task.execution(), 1)).expect("otherwise eligible");
    assert!(matches!(
        host.store.commit_transition(host.history, plan.clone()),
        Err(StoreError::RecoveryRequired)
    ));
    assert!(
        !host
            .recovery(&Survey(None))
            .verify_restore()
            .expect("unavailable")
    );
    let mut unknown = inventory(&host);
    unknown.writers.push(foreign(host.session));
    assert!(
        !host
            .recovery(&Survey(Some(unknown)))
            .verify_restore()
            .expect("unknown writer")
    );
    assert_eq!(host.snapshot(client.scope, id), task);
    host.close();
    let host = backup.reopen_at(client.scope.epoch);
    assert_eq!(
        host.delivery(&Offline).dispatch(id),
        Err(WorkerError::RecoveryRequired)
    );
    assert!(
        host.recovery(&Survey(Some(inventory(&host))))
            .verify_restore()
            .expect("verified")
    );
    host.store
        .commit_transition(host.history, plan)
        .expect("now dispatchable");
}

#[test]
fn a_concurrent_command_invalidates_the_survey_without_clearing_any_holds() {
    let original = Database::temporary();
    let backup = Database::temporary();
    let host = original.create();
    let id = host
        .service
        .submit(host.client(1).create(1, 2, 3))
        .expect("create")
        .task;
    host.store.backup(&backup.path()).expect("backup");
    host.close();
    let host = backup.restore();
    let client = host.client(1);
    let task = host.snapshot(client.scope, id);
    let plan = CommitPlan::restore_verified(&task, &[]).expect("held");
    assert!(matches!(
        host.store.commit_transition(host.history, plan),
        Err(StoreError::InvalidPlan)
    ));
    let watermark = host
        .store
        .recovery_watermark(host.history)
        .expect("watermark")
        .expect("closed");
    host.service
        .submit(client.pause(2, id, task.control_version()))
        .expect("concurrent pause");
    assert_eq!(
        host.store
            .verify_inventory(host.history, watermark, inventory(&host)),
        Err(StoreFailure::StalePlan)
    );
    assert!(host.snapshot(client.scope, id).is_frozen());
    let mut wrong = inventory(&host);
    wrong.sessions.clear();
    assert!(
        !host
            .recovery(&Survey(Some(wrong)))
            .verify_restore()
            .expect("missing session")
    );
    assert!(
        host.recovery(&Survey(Some(inventory(&host))))
            .verify_restore()
            .expect("clean survey")
    );
    let current = host.snapshot(client.scope, id);
    assert_eq!(current.desired(), ito_domain::Desired::Paused);
    assert!(!current.is_frozen());
    assert_eq!(current.revision().get(), 4);
    assert!(
        host.recovery(&Survey(None))
            .verify_restore()
            .expect("already verified")
    );
    assert_eq!(host.snapshot(client.scope, id), current);
}
