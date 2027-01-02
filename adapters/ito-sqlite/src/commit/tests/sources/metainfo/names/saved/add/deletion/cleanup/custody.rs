//! Released work must yield to new owners without holding up the rest of
//! the queue. A custom group has no managed cleanup rights.

use super::*;

#[test]
fn a_custom_host_control_file_never_becomes_internal_cleanup() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (_, task) = add(&store, request.clone(), create, Start::Paused)?;
    let (request, plan) = remove(request, &task);
    store.commit(request.clone(), plan.clone()).expect("remove");
    let release = CommitPlan::release(plan.next()).expect("stopped");
    let drain = drain(request.scope.profile, manifest());
    assert_eq!(
        store.release_files(store.history(), release, &drain),
        Ok(true)
    );
    assert!(matches!(
        store.next_deletion(store.history(), None),
        Ok(None)
    ));
    assert_eq!(
        store.deletion_status(request.scope, task.execution().task),
        Ok(vec![])
    );
    store.close()
}

#[test]
fn a_new_claim_on_the_original_token_preempts_even_an_already_read_cleanup() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (plain, removal) = prepare(&store, request.clone(), create)?;
    store.commit(plain, removal.clone()).expect("plain");
    release(&store, &removal);
    let history = store.history();
    let (first, base) = store
        .next_deletion(history, None)
        .expect("queue")
        .expect("edge");
    assert_eq!(first.member.key(), DeletionKey::Internal(0));
    let issue = DeletionPlan::cleanup(&first, DeletionPhase::Isolating).expect("isolate");
    let held = drain(history.profile, base);

    // A newly accepted independent host can reuse the original artifact
    // number after release. Its container is different.
    let Command::Create(mut fresh) = request.command else {
        unreachable!()
    };
    fresh.request = RequestId::new(81).expect("new create");
    let new = Request {
        command: Command::Create(fresh),
        ..request
    };
    let Admission::Create {
        task, execution, ..
    } = store.prepare(new.clone()).expect("reserve")
    else {
        unreachable!()
    };
    let plan = CommitPlan::create(
        fresh,
        Assignment {
            task,
            execution,
            session: Session {
                instance: InstanceId::new(62).expect("instance"),
                epoch: InstanceEpoch::new(82).expect("epoch"),
            },
        },
    );
    let unrelated = Manifest {
        container: FileIdentity::new(52).expect("other"),
        ..manifest()
    };
    assert_eq!(
        unrelated.artifacts[0].identity,
        managed().artifacts[0].identity
    );
    store
        .commit_files(new, plan, unrelated, None)
        .expect("new owner");
    assert_eq!(
        store.commit_cleanup(history, issue, &held),
        Err(StoreFailure::StalePlan)
    );
    let (second, _) = store
        .next_deletion(history, None)
        .expect("queue")
        .expect("checkpoint");
    assert_eq!(second.member.key(), DeletionKey::Internal(1));
    use DeletionPhase::*;
    let mut item = second;
    for phase in [Isolating, Isolated, Erasing, Removed] {
        let plan = DeletionPlan::cleanup(&item, phase).expect("advance");
        store
            .commit_cleanup(history, plan.clone(), &held)
            .expect("committed");
        assert_eq!(
            store.commit_cleanup(history, plan.clone(), &held),
            Err(StoreFailure::StalePlan)
        );
        item = plan.next().clone();
    }
    assert!(matches!(store.next_deletion(history, None), Ok(None)));
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert!(matches!(store.next_deletion(history, None), Ok(None)));
    assert_eq!(
        store.deletion_status(request.scope, first.task),
        Ok(vec![
            (DeletionKey::Internal(0), Pending),
            (DeletionKey::Internal(1), Removed)
        ])
    );
    store.close()
}

#[test]
fn released_work_is_paged_by_epoch_and_cursor_without_sorting_the_whole_queue() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let removal = granted(&store, request, create)?;
    release(&store, &removal);
    let db = Connection::open(&path)?;
    let plan = db
        .prepare(
            "EXPLAIN QUERY PLAN SELECT number FROM ready_deletions
             WHERE store_epoch=?1 AND number>?2 ORDER BY number LIMIT 1",
        )?
        .query_map([store.history().epoch.get(), 0], |r| r.get::<_, String>(3))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert!(
        plan.iter().any(|row| row.contains("pending_deletions")),
        "{plan:?}"
    );
    assert!(
        !plan.iter().any(|row| row.contains("TEMP B-TREE")),
        "{plan:?}"
    );
    store.close()
}
