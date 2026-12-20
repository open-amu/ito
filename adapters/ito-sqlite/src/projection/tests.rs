//! Rebuild after each commit so a passing plan cannot hide missing projection facts.

mod constraints;
mod history;
mod ignored;
mod pauses;
mod recovery;
mod revision;

use ito_domain::{
    Attempt, Binding, BindingId, CreateAttempt, CreateOutcome, CreateRejection, Download,
    ExecutionId, InstanceEpoch, InstanceId, NonExecution, NonExecutionProof, OutputId,
    RejectionCode, RequestId, Session, SourceId, TaskId,
};
use ito_ports::{
    acceptance::{Assignment, Create, Remove},
    store::{Claim, ProfileId, StoreEpoch},
};

use super::*;

fn legacy_fixture() -> Connection {
    let db = Connection::open_in_memory().expect("memory database");
    db.execute_batch("PRAGMA foreign_keys=ON")
        .expect("constraints");
    db.execute_batch(include_str!("../../migrations/001_meta.sql"))
        .expect("metadata");
    db.execute_batch("INSERT INTO store_meta VALUES (1,1,1)")
        .expect("profile");
    db.execute_batch(include_str!("../../migrations/002_projection.sql"))
        .expect("projection");
    db.execute_batch(include_str!("../../migrations/003_acceptance.sql"))
        .expect("acceptance");
    db.execute_batch("PRAGMA application_id=1230262065; PRAGMA user_version=1;")
        .expect("legacy format");
    db
}

fn upgrade(db: &Connection) {
    let tx = db.unchecked_transaction().expect("upgrade transaction");
    let mode = crate::OpenMode::Existing {
        profile: ProfileId::new(1).expect("profile"),
        epoch: StoreEpoch::new(1).expect("epoch"),
    };
    crate::open::activate(&tx, mode, 1).expect("upgrade projection");
    tx.commit().expect("commit upgrade");
}

fn fixture() -> Connection {
    let db = legacy_fixture();
    upgrade(&db);
    db
}

fn persist(db: &Connection, plan: CommitPlan) -> Task {
    let next = plan.next();
    let id = next.execution().task;
    let output = next.download().output;
    let tx = db.unchecked_transaction().expect("write transaction");
    assert!(plan.matches(
        task(&tx, id).expect("load").as_ref(),
        claim(&tx, output).expect("owner")
    ));
    apply_plan(&tx, &plan, number(next.revision().get()).expect("sequence")).expect("apply");
    tx.commit().expect("commit");
    assert_eq!(claim(db, output).expect("owner"), Claim::held_by(next));
    let rebuilt = task(db, id).expect("read").expect("stored");
    assert_eq!(&rebuilt, next);
    rebuilt
}

fn create_plan() -> CommitPlan {
    CommitPlan::create(
        Create {
            request: RequestId::new(1).expect("request"),
            download: Download {
                source: SourceId::new(2).expect("source"),
                output: OutputId::new(3).expect("output"),
            },
        },
        Assignment {
            task: TaskId::new(4).expect("task"),
            execution: ExecutionId::new(5).expect("execution"),
            session: Session {
                instance: InstanceId::new(6).expect("instance"),
                epoch: InstanceEpoch::new(7).expect("session"),
            },
        },
    )
}

fn initial(db: &Connection) -> Task {
    persist(db, create_plan())
}

fn removed(task: &Task) -> CommitPlan {
    CommitPlan::remove(
        task,
        Remove {
            task: task.execution().task,
            request: RequestId::new(2).expect("request"),
            expected: task.control_version(),
        },
    )
    .expect("remove")
}

fn dispatch(db: &Connection, task: &Task, number: u64) -> (Task, CreateAttempt) {
    let attempt = CreateAttempt {
        execution: task.execution(),
        number: Attempt::new(number).expect("delivery"),
    };
    (
        persist(db, CommitPlan::dispatch(task, attempt).expect("dispatch")),
        attempt,
    )
}

fn conflict(task: &Task, attempt: CreateAttempt, id: u64) -> CommitPlan {
    CommitPlan::compare_create_outcome(
        task,
        attempt,
        CreateOutcome::Bound(BindingId::new(id).expect("writer")),
    )
    .expect("same attempt")
    .expect("different writer")
}

fn take(db: &Connection, attempt: CreateAttempt) -> InventoryTicket {
    claim_inventory(db, attempt, 1)
        .expect("claim inventory")
        .expect("pending")
}
