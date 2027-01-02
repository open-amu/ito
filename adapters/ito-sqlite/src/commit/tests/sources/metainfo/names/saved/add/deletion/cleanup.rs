//! A release is necessary but insufficient. Only the original managed
//! groups supply internal cleanup objects and a fresh exclusive lease.

use super::*;
use sha2::{Digest, Sha256};

mod custody;
mod restore;

fn granted(store: &SqliteStore, request: Request, create: CommitPlan) -> Result<CommitPlan> {
    let (request, plan) = prepare(store, request, create)?;
    let (_, _, files) = store
        .deletion_review(request.scope, plan.next().execution().task)
        .expect("review");
    store
        .commit_deletion(request, plan.clone(), &files)
        .expect("confirmed list");
    Ok(plan)
}

#[test]
fn lease_list_epoch_and_revision_are_rechecked_after_release_and_each_refusal() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let removal = granted(&store, request.clone(), create)?;
    let history = store.history();
    let task = removal.next().execution().task;
    assert!(matches!(store.next_deletion(history, None), Ok(None)));
    release(&store, &removal);
    let (first, base) = store
        .next_deletion(history, None)
        .expect("work")
        .expect("first");
    assert!(base == managed());
    let (_, other) = store
        .next_deletion(history, Some(first.number))
        .expect("page")
        .expect("second");
    assert!(other == base);
    let digest = |s: &str| -> [u8; 32] { Sha256::digest(s.as_bytes()).into() };
    assert_eq!(
        first.member,
        DeletionMember::Payload {
            file: file(1),
            claim: FileIdentity::new(21).expect("claim"),
            identity: FileIdentity::new(21).expect("stamp"),
            parent: FileIdentity::new(19).expect("parent"),
            inode: core::num::NonZeroU128::new(u128::MAX - 1),
            folders: vec![digest("Album"), digest("bonus")],
            leaf: digest("a"),
        }
    );
    assert_eq!(first.revision, 1);
    use DeletionPhase::*;
    let issue = DeletionPlan::cleanup(&first, Isolating).expect("isolate");
    let wrong = drain(ProfileId::new(68).expect("other"), base.clone());
    assert_eq!(
        store.commit_cleanup(history, issue.clone(), &wrong),
        Err(StoreFailure::Unauthorized)
    );
    let wrong = drain(history.profile, manifest());
    assert_eq!(
        store.commit_cleanup(history, issue.clone(), &wrong),
        Err(StoreFailure::StalePlan)
    );
    let held = drain(history.profile, base);
    let mut altered = first.clone();
    if let DeletionMember::Payload { folders, .. } = &mut altered.member {
        folders[1] = digest("moved");
    }
    let forged = DeletionPlan::cleanup(&altered, Isolating).expect("changed");
    assert_eq!(
        store.commit_cleanup(history, forged, &held),
        Err(StoreFailure::StalePlan)
    );
    let db = Connection::open(&path)?;
    db.execute_batch(
        "CREATE TRIGGER suppress BEFORE UPDATE ON deletions BEGIN SELECT RAISE(IGNORE); END;",
    )?;
    assert_eq!(
        store.commit_cleanup(history, issue.clone(), &held),
        Err(StoreFailure::Corrupt)
    );
    db.execute_batch("DROP TRIGGER suppress")?;
    drop(db);
    store
        .commit_cleanup(history, issue.clone(), &held)
        .expect("issue");
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (issued, _) = store
        .next_deletion(history, None)
        .expect("reopen")
        .expect("pending observation");
    assert_eq!(&issued, issue.next());
    let refusal = DeletionPlan::cleanup(&issued, Pending).expect("definite refusal");
    store
        .commit_cleanup(history, refusal.clone(), &held)
        .expect("pending");
    assert_eq!(
        store.commit_cleanup(history, issue, &held),
        Err(StoreFailure::StalePlan)
    );
    let retry = DeletionPlan::cleanup(refusal.next(), Isolating).expect("new call");
    store
        .commit_cleanup(history, retry.clone(), &held)
        .expect("issued again");
    let late = DeletionPlan::cleanup(&issued, Isolated).expect("late evidence");
    assert_eq!(
        store.commit_cleanup(history, late, &held),
        Err(StoreFailure::StalePlan)
    );
    let mut current = retry.next().clone();
    for phase in [Isolated, Erasing, Isolated, Erasing, Unknown] {
        let change = DeletionPlan::cleanup(&current, phase).expect("transition");
        store
            .commit_cleanup(history, change.clone(), &held)
            .expect("recorded");
        current = change.next().clone();
    }
    assert_eq!(
        store.deletion_status(request.scope, task),
        Ok(vec![
            (DeletionKey::Payload(file(1)), Unknown),
            (DeletionKey::Payload(file(3)), Pending),
            (DeletionKey::Internal(0), Pending),
            (DeletionKey::Internal(1), Pending),
        ])
    );
    let (next, _) = store
        .next_deletion(history, None)
        .expect("work")
        .expect("second");
    assert_eq!(next.member.key(), DeletionKey::Payload(file(3)));
    let proposal = DeletionPlan::cleanup(&next, Skipped).expect("skip");
    let copy = dir.path().join("copy.db");
    store.backup(&copy)?;
    store.close()?;
    let restored = SqliteStore::restore(&path, &copy, None, FixedClock)?;
    assert_eq!(
        restored.commit_cleanup(history, proposal.clone(), &held),
        Err(StoreFailure::WrongEpoch)
    );
    use ito_ports::recovery::{ProfileInventory, RecoveryStore};
    let new = restored.history();
    let mark = restored
        .recovery_watermark(new)
        .expect("watermark")
        .expect("hold");
    assert_eq!(
        restored.verify_inventory(
            new,
            mark,
            ProfileInventory {
                history: new,
                sessions: vec![],
                writers: vec![]
            }
        ),
        Ok(true)
    );
    assert!(matches!(restored.next_deletion(new, None), Ok(None)));
    assert_eq!(
        restored.commit_cleanup(new, proposal, &held),
        Err(StoreFailure::StalePlan)
    );
    restored.close()
}

#[test]
fn a_forged_member_or_lost_entry_cannot_become_cleanup_work() -> Result<()> {
    for (trigger, statement) in [
        (
            "protect_removal_review",
            "UPDATE deletion_grants SET control_version=control_version+1",
        ),
        (
            "protect_reviewed_object",
            "UPDATE deletions SET leaf=zeroblob(32) WHERE file_id IS NOT NULL",
        ),
        (
            "protect_reviewed_object",
            "UPDATE deletions SET phase='removed'",
        ),
        (
            "retain_reviewed_object",
            "DELETE FROM deletions WHERE ordinal=0",
        ),
    ] {
        let (dir, mode, request, create) = example();
        let path = dir.path().join("profile.db");
        let store = SqliteStore::open(&path, mode, FixedClock)?;
        let plan = granted(&store, request.clone(), create)?;
        release(&store, &plan);
        let db = Connection::open(&path)?;
        assert!(db.execute(statement, []).is_err());
        assert!(
            db.execute(
                "INSERT OR REPLACE INTO deletions SELECT * FROM deletions",
                []
            )
            .is_err()
        );
        damage(&db, trigger, statement)?;
        assert_eq!(
            store.deletion_status(request.scope, plan.next().execution().task),
            Err(StoreFailure::Corrupt)
        );
        store.close()?;
        db.execute_batch("DELETE FROM events")?;
        drop(db);
        assert!(matches!(
            SqliteStore::open(&path, mode, FixedClock),
            Err(StoreError::Corrupt)
        ));
    }
    Ok(())
}
