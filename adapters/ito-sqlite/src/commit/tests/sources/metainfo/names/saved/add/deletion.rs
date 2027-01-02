//! Only a removal carrying the exact original allocation list can
//! authorize visible file deletion. Ordinary removals keep those files.

use super::super::replacement::pins::drain;
use super::*;
use ito_ports::deletion::{
    DeletionKey, DeletionMember, DeletionPhase, DeletionPlan, DeletionStore,
};

mod cleanup;
mod reserved;

fn managed() -> Manifest {
    let mut group = manifest();
    group.artifacts[0].key = "edge".into();
    group.artifacts[0].target.path = "edge".into();
    group.artifacts.push(Artifact {
        target: Target {
            kind: FileKind::Control,
            path: "checkpoint".into(),
        },
        key: "checkpoint".into(),
        identity: FileIdentity::new(12).expect("checkpoint"),
    });
    group
}

fn prepare(
    store: &SqliteStore,
    request: Request,
    create: CommitPlan,
) -> Result<(Request, CommitPlan)> {
    prepare_with(store, request, create, payload(3, "Album/c"))
}

fn prepare_with(
    store: &SqliteStore,
    request: Request,
    create: CommitPlan,
    last: Payload,
) -> Result<(Request, CommitPlan)> {
    let first = create
        .with_initial(initial(Start::Paused))
        .expect("initial");
    let task = first.next().clone();
    let copied = request.clone();
    store.writer.transact(move |db| {
        let group = ManagedFiles {
            manifest: &managed(),
            sources: None,
            metainfo: Some(&crate::sources::metainfo::Record::new(named("Album"))),
            payloads: Some(&[payload(1, "Album/bonus/a")]),
        };
        accept_with_files(db, &FixedClock, copied, &first, Some(group))
    })?;
    let next = Choice::choose(request.clone(), &task, 6, &[file(3)]);
    next.submit(store, vec![last])?;
    Ok(remove(request, next.plan.next()))
}

fn remove(request: Request, task: &Task) -> (Request, CommitPlan) {
    let command = Remove {
        request: RequestId::new(7).expect("remove"),
        expected: task.control_version(),
        task: task.execution().task,
    };
    (
        Request {
            command: Command::Remove(command),
            ..request
        },
        CommitPlan::remove(task, command).expect("remove"),
    )
}

fn release(store: &SqliteStore, plan: &CommitPlan) {
    let drain = drain(store.history().profile, managed());
    let release = CommitPlan::release(plan.next()).expect("stopped");
    assert_eq!(
        store.release_files(store.history(), release, &drain),
        Ok(true)
    );
}

#[test]
fn oversized_review_fields_are_refused_before_a_removal_can_enter_the_writer() -> Result<()> {
    use ito_ports::files::{MAX_KEY_BYTES, MAX_PATH_BYTES};
    let (dir, mode, request, create) = example();
    let store = SqliteStore::open(&dir.path().join("profile.db"), mode, FixedClock)?;
    let (request, plan) = prepare(&store, request, create)?;
    let task = plan.next().execution().task;
    let (prior, root, files) = store.deletion_review(request.scope, task).expect("review");
    assert_eq!(root, managed().root);
    let oversized = "a".repeat(MAX_PATH_BYTES + 1);
    for index in 0..4 {
        let mut wrong = files.clone();
        match index {
            0 => wrong[0].saved.as_mut().expect("saved").path = oversized.clone(),
            1 => wrong[0].artifact.target.path = oversized.clone(),
            2 => wrong[0].artifact.key = "b".repeat(MAX_KEY_BYTES + 1),
            _ => wrong.resize(8193, files[0].clone()),
        }
        assert_eq!(
            store.commit_deletion(request.clone(), plan.clone(), &wrong),
            Err(StoreFailure::OutOfRange)
        );
        assert_eq!(store.receipt(request.scope, request.command.id()), Ok(None));
        assert_eq!(current(&store, &prior)?, prior);
    }
    store.close()
}

#[test]
fn a_single_consent_covers_every_reserved_member_including_deselected_ones() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (request, plan) = prepare(&store, request, create)?;
    let scope = request.scope;
    let task = plan.next().execution().task;
    let (prior, root, files) = store.deletion_review(scope, task).expect("review");
    assert_eq!(root, managed().root);
    assert_eq!(plan.expected(), Some(&prior));
    assert!(files == [payload(1, "Album/bonus/a"), payload(3, "Album/c")]);
    let other = store.authorize(PrincipalId::new(51).expect("other"))?;
    assert!(matches!(
        store.deletion_review(other, task),
        Err(StoreFailure::Unauthorized)
    ));
    assert_eq!(
        store.deletion_status(other, task),
        Err(StoreFailure::Unauthorized)
    );
    assert_eq!(
        store.commit_deletion(
            Request {
                scope: other,
                ..request.clone()
            },
            plan.clone(),
            &files
        ),
        Err(StoreFailure::Unauthorized)
    );
    for wrong in [
        vec![files[1].clone()],
        vec![files[1].clone(), files[0].clone()],
        vec![payload(1, "Album/a"), files[1].clone()],
    ] {
        assert_eq!(
            store.commit_deletion(request.clone(), plan.clone(), &wrong),
            Err(StoreFailure::StalePlan)
        );
    }
    let db = Connection::open(&path)?;
    for table in ["deletion_grants", "deletions", "events"] {
        db.execute_batch(&format!(
            "CREATE TRIGGER suppress BEFORE INSERT ON {table} BEGIN SELECT RAISE(IGNORE); END"
        ))?;
        assert_eq!(
            store.commit_deletion(request.clone(), plan.clone(), &files),
            Err(StoreFailure::Corrupt)
        );
        db.execute_batch("DROP TRIGGER suppress")?;
        assert_eq!(store.receipt(scope, request.command.id()), Ok(None));
        assert_eq!(current(&store, &prior)?, prior);
        for table in ["deletion_grants", "deletions"] {
            assert!(!db.prepare(&format!("SELECT 1 FROM {table}"))?.exists([])?);
        }
    }
    let accepted = store
        .commit_deletion(request.clone(), plan.clone(), &files)
        .expect("delete");
    assert_eq!(
        store.commit_deletion(request.clone(), plan.clone(), &files),
        Ok(accepted)
    );
    let Command::Remove(mut different) = request.command else {
        unreachable!()
    };
    different.request = RequestId::new(333).expect("other request");
    let unrelated = CommitPlan::remove(&prior, different).expect("other plan");
    assert_eq!(
        store.commit_deletion(request.clone(), unrelated, &files),
        Err(StoreFailure::InvalidPlan)
    );
    assert_eq!(
        store.prepare(request.clone()),
        Err(StoreFailure::RequestConflict)
    );
    assert_eq!(
        store.commit(request.clone(), plan.clone()),
        Err(StoreFailure::RequestConflict)
    );
    assert!(matches!(
        store.next_deletion(store.history(), None),
        Ok(None)
    ));
    assert!(matches!(
        store.deletion_review(scope, task),
        Err(StoreFailure::StalePlan)
    ));
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert!(matches!(
        store.next_deletion(store.history(), None),
        Ok(None)
    ));
    assert_eq!(
        store.commit_deletion(request.clone(), plan.clone(), &files),
        Ok(accepted)
    );
    release(&store, &plan);
    assert!(!db.prepare("SELECT 1 FROM saved_files")?.exists([])?);
    assert!(!db.prepare("SELECT 1 FROM task_file_names")?.exists([])?);
    store.close()?;
    db.execute_batch("DELETE FROM events")?;
    drop(db);
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(
        store.commit_deletion(request.clone(), plan.clone(), &files),
        Ok(accepted)
    );
    let mut changed = files;
    changed[0].saved.as_mut().expect("named").inode = core::num::NonZeroU128::new(33);
    assert_eq!(
        store.commit_deletion(request, plan.clone(), &changed),
        Err(StoreFailure::RequestConflict)
    );
    store.revoke(scope.principal)?;
    assert_eq!(
        store.deletion_status(scope, task),
        Err(StoreFailure::Unauthorized)
    );
    assert!(
        store
            .next_deletion(store.history(), None)
            .expect("durable")
            .is_some()
    );
    store.close()
}

#[test]
fn ordinary_removal_cannot_be_upgraded_to_delete_user_files_on_replay() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (request, plan) = prepare(&store, request, create)?;
    let task = plan.next().execution().task;
    let (_, _, files) = store.deletion_review(request.scope, task).expect("review");
    let receipt = store
        .commit(request.clone(), plan.clone())
        .expect("plain removal");
    assert_eq!(
        store.commit_deletion(request.clone(), plan.clone(), &files),
        Err(StoreFailure::RequestConflict)
    );
    assert!(matches!(
        store.next_deletion(store.history(), None),
        Ok(None)
    ));
    release(&store, &plan);
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(store.commit(request.clone(), plan.clone()), Ok(receipt));
    assert_eq!(
        store.commit_deletion(request.clone(), plan, &files),
        Err(StoreFailure::RequestConflict)
    );
    assert_eq!(
        store.deletion_status(request.scope, task),
        Ok(vec![
            (DeletionKey::Internal(0), DeletionPhase::Pending),
            (DeletionKey::Internal(1), DeletionPhase::Pending),
        ])
    );
    store.close()
}
