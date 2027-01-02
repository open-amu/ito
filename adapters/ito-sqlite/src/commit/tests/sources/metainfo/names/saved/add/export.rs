//! A verified copy is independent of the task projection. A lost answer
//! or a change of writer must not publish a second file or revive consent.

use super::*;
use ito_ports::{
    acceptance::PrincipalId,
    export::{ExportPhase, ExportPlan, ExportProof, ExportRecord, ExportSource, ExportStore},
    playback::{PlaybackGrant, PlaybackStore},
};

mod recovery;

fn sealed(store: &SqliteStore, request: Request, create: CommitPlan) -> Result<Task> {
    let (_, task) = add(store, request, create, Start::Run)?;
    let bound = live::confirmed(store, &task)?;
    let binding = bound.writers().bindings().next().expect("live writer");
    let (choice, _, _) = store.group(store.history(), &bound).expect("confirmed");
    let capture = live::snapshot(1, binding, &choice);
    let plan = CommitPlan::checkpoint(&bound, capture).expect("checkpoint");
    store
        .save_checkpoint(store.history(), plan.clone())
        .expect("sealed");
    assert!(
        plan.next()
            .completion()
            .expect("complete")
            .wanted_complete()
    );
    Ok(plan.next().clone())
}

fn parked(store: &SqliteStore, request: Request, create: CommitPlan) -> Result<Task> {
    let bound = sealed(store, request, create)?;
    park(store, &bound)
}

fn park(store: &SqliteStore, bound: &Task) -> Result<Task> {
    let mut next = bound.execution();
    next.id = store.next_execution(store.history()).expect("successor");
    next.generation = Generation::new(2).expect("successor");
    next.session.epoch = InstanceEpoch::new(9).expect("session");
    let retirement =
        CommitPlan::retire(bound, next, RetirementCompletion::Preserve).expect("retire");
    store.writer.transact(move |db| retire(db, &retirement))?;
    current(store, bound)
}

fn copy(store: &SqliteStore, request: Request, task: &Task) -> (PlaybackGrant, ExportRecord) {
    let scope = request.scope;
    let id = task.execution().task;
    let key = task.selection().expect("selection").key();
    let grant = store
        .playback_grant(scope, id, key, file(1))
        .expect("selected");
    let source = ExportSource {
        task: id,
        file: file(1),
        control_version: task.control_version(),
        identity: FileIdentity::new(21).expect("saved member"),
        length: 1,
    };
    assert_eq!(store.export_source(scope, grant), Ok(source.clone()));
    let record = ExportRecord {
        history: store.history(),
        source,
        destination: [7; 32],
        parent: [8; 32],
        proof: ExportProof {
            token: FileIdentity::new(83).expect("copy"),
            inode: u128::MAX,
            length: 1,
            digest: [19; 32],
        },
        phase: ExportPhase::Prepared,
    };
    (grant, record)
}

#[test]
fn only_a_current_owner_can_advance_the_exact_prior_export_once() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let task = parked(&store, request.clone(), create)?;
    let (grant, record) = copy(&store, request.clone(), &task);
    let id = record.source.task;
    let scope = request.scope;
    let destination = record.destination;
    let lookup = |scope| store.export_record(scope, id, destination);
    assert_eq!(lookup(scope), Ok(None));
    let prepare = |r| ExportPlan::prepare_export(r, grant).expect("prepare");
    let mut forged = record.clone();
    forged.source.identity = FileIdentity::new(29).expect("different source");
    assert_eq!(
        store.commit_export(scope, prepare(forged)),
        Err(StoreFailure::StalePlan)
    );
    let start = prepare(record.clone());
    let other = store.authorize(PrincipalId::new(62).expect("other"))?;
    assert_eq!(lookup(other), Err(StoreFailure::Unauthorized));
    assert_eq!(
        store.export_source(other, grant),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        store.commit_export(other, start.clone()),
        Err(StoreFailure::Unauthorized)
    );
    let db = Connection::open(&path)?;
    for table in ["exports", "export_counts"] {
        db.execute_batch(&format!(
            "CREATE TRIGGER skip_export BEFORE INSERT ON {table} BEGIN SELECT RAISE(IGNORE); END;"
        ))?;
        assert_eq!(
            store.commit_export(scope, start.clone()),
            Err(StoreFailure::Corrupt)
        );
        assert_eq!(lookup(scope), Ok(None));
        db.execute_batch("DROP TRIGGER skip_export")?;
    }
    store.commit_export(scope, start.clone()).expect("prepared");
    assert_eq!(
        store.commit_export(scope, start),
        Err(StoreFailure::StalePlan)
    );
    let mut duplicate = record.clone();
    duplicate.destination = [31; 32];
    assert_eq!(
        store.commit_export(scope, prepare(duplicate)),
        Err(StoreFailure::RequestConflict)
    );
    let mut changed = record.clone();
    changed.proof.digest = [42; 32];
    let altered = ExportPlan::publish_export(&changed, grant).expect("publish");
    assert_eq!(
        store.commit_export(scope, altered),
        Err(StoreFailure::StalePlan)
    );
    let publish = ExportPlan::publish_export(&record, grant).expect("publish");
    store.revoke(scope.principal)?;
    assert_eq!(
        store.commit_export(scope, publish.clone()),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(lookup(scope), Err(StoreFailure::Unauthorized));
    let renewed = store.authorize(scope.principal)?;
    assert_eq!(lookup(renewed), Ok(Some(record.clone())));
    db.execute_batch(
        "CREATE TRIGGER skip_export BEFORE UPDATE ON exports BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    assert_eq!(
        store.commit_export(renewed, publish.clone()),
        Err(StoreFailure::Corrupt)
    );
    assert_eq!(lookup(renewed), Ok(Some(record)));
    db.execute_batch("DROP TRIGGER skip_export")?;
    store
        .commit_export(renewed, publish.clone())
        .expect("publishing");
    assert_eq!(
        store.commit_export(renewed, publish.clone()),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(lookup(renewed), Ok(Some(publish.next().clone())));
    assert_eq!(current(&store, &task)?, task);
    store.close()
}

#[test]
fn a_reconciled_rename_survives_release_pruning_and_a_lost_confirmation() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let task = parked(&store, request.clone(), create)?;
    let (grant, record) = copy(&store, request.clone(), &task);
    let id = record.source.task;
    let scope = request.scope;
    let prepare = ExportPlan::prepare_export(record.clone(), grant).expect("prepare");
    store.commit_export(scope, prepare).expect("prepare");
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        store.export_record(scope, id, record.destination),
        Ok(Some(record.clone()))
    );
    let publish = ExportPlan::publish_export(&record, grant).expect("publish");
    store
        .commit_export(scope, publish.clone())
        .expect("publish");
    let command = Remove {
        request: RequestId::new(9).expect("remove"),
        task: id,
        expected: task.control_version(),
    };
    let remove = CommitPlan::remove(&task, command).expect("remove");
    let release = CommitPlan::release(remove.next()).expect("release");
    store
        .commit(
            Request {
                command: Command::Remove(command),
                ..request
            },
            remove,
        )
        .expect("remove");
    assert!(store.writer.transact(move |db| release_with_files(
        db,
        &release,
        Some(&manifest())
    ))?);
    assert_eq!(
        store.export_source(scope, grant),
        Err(StoreFailure::StalePlan)
    );
    store.close()?;
    let db = Connection::open(&path)?;
    assert!(!db.prepare("SELECT 1 FROM saved_files")?.exists([])?);
    db.execute_batch("DELETE FROM events")?;
    drop(db);
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        store.export_record(scope, id, record.destination),
        Ok(Some(publish.next().clone()))
    );
    let confirm = ExportPlan::confirm_export(publish.next()).expect("confirmed");
    store
        .commit_export(scope, confirm.clone())
        .expect("confirmed");
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        store.commit_export(scope, confirm.clone()),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(
        store.export_record(scope, id, record.destination),
        Ok(Some(confirm.next().clone()))
    );
    store.close()
}

#[test]
fn a_control_change_disarms_prepared_publication_even_with_all_files_held() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let task = parked(&store, request.clone(), create)?;
    let (grant, record) = copy(&store, request.clone(), &task);
    let scope = request.scope;
    let prepare = ExportPlan::prepare_export(record.clone(), grant).expect("prepare");
    store.commit_export(scope, prepare).expect("prepared");
    let publish = ExportPlan::publish_export(&record, grant).expect("publish");
    let command = Pause {
        request: RequestId::new(9).expect("pause"),
        task: record.source.task,
        expected: task.control_version(),
    };
    let pause = CommitPlan::pause(&task, command).expect("pause");
    store
        .commit(
            Request {
                command: Command::Pause(command),
                ..request
            },
            pause.clone(),
        )
        .expect("pause");
    assert_eq!(
        store.export_source(scope, grant),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(
        store.commit_export(scope, publish),
        Err(StoreFailure::StalePlan)
    );
    let (fresh, _) = copy(&store, request, pause.next());
    assert_ne!(fresh.control_version, grant.control_version);
    assert_eq!(
        store.export_record(scope, record.source.task, record.destination),
        Ok(Some(record))
    );
    store.close()
}
