//! A backup cannot prove outcomes on its displaced branch. An old queue
//! must not be shown as live work even after recovery is verified.

use super::*;
use DeletionPhase::*;
use ito_ports::recovery::{ProfileInventory, RecoveryStore};

#[test]
fn ordinary_removal_after_restore_cannot_reuse_a_displaced_internal_grant() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let copy = dir.path().join("backup.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let (plain, removal) = prepare(&store, request, create)?;
    let task = removal.next().execution().task;
    let session = removal.next().execution().session;
    store.backup(&copy)?;
    store
        .commit(plain.clone(), removal.clone())
        .expect("remove");
    release(&store, &removal);
    let prior = store.history();
    let (old, base) = store
        .next_deletion(prior, None)
        .expect("queue")
        .expect("edge");
    let stale = DeletionPlan::cleanup(&old, Isolating).expect("old grant");
    store.close()?;

    let store = SqliteStore::restore(&path, &copy, None, FixedClock)?;
    let now = store.history();
    let mark = store
        .recovery_watermark(now)
        .expect("watermark")
        .expect("barrier");
    assert_eq!(
        store.verify_inventory(
            now,
            mark,
            ProfileInventory {
                history: now,
                sessions: vec![session],
                writers: vec![]
            }
        ),
        Ok(true)
    );
    let scope = store.authorize(plain.scope.principal)?;
    assert_eq!(store.deletion_status(scope, task), Ok(vec![]));
    assert!(matches!(store.next_deletion(now, None), Ok(None)));
    let current = store
        .task(scope, task)
        .expect("snapshot")
        .expect("old task");
    let window = store.issue_window(scope, ito_ports::acceptance::WindowId::LOCAL_TTL)?;
    let (fresh, plan) = remove(
        Request {
            scope,
            window,
            ..plain
        },
        &current,
    );
    store.commit(fresh, plan.clone()).expect("new removal");
    release(&store, &plan);
    let (item, actual) = store
        .next_deletion(now, None)
        .expect("queue")
        .expect("edge");
    assert!(actual == base);
    assert_eq!(
        item,
        ito_ports::deletion::DeletionRecord {
            history: now,
            ..old
        }
    );
    let lease = drain(now.profile, actual);
    assert_eq!(
        store.commit_cleanup(prior, stale.clone(), &lease),
        Err(StoreFailure::WrongEpoch)
    );
    assert_eq!(
        store.commit_cleanup(now, stale, &lease),
        Err(StoreFailure::StalePlan)
    );
    assert_eq!(
        store.deletion_status(scope, task),
        Ok(vec![
            (DeletionKey::Internal(0), Pending),
            (DeletionKey::Internal(1), Pending)
        ])
    );
    store.close()
}

#[test]
fn restore_keeps_known_outcomes_and_retires_every_unsettled_payload_or_internal_grant() -> Result<()>
{
    check(&[
        &[],
        &[Isolating],
        &[Isolating, Isolated],
        &[Isolating, Isolated, Erasing],
    ])?;
    check(&[
        &[Isolating, Isolated, Erasing, Removed],
        &[Skipped],
        &[Isolating, Isolated, Erasing, Unknown],
        &[],
    ])?;
    check(&[&[Isolating], &[Skipped]])
}

fn check(transitions: &[&[DeletionPhase]]) -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let copy = dir.path().join("backup.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let plan = if transitions.len() == 2 {
        let (plain, removal) = prepare(&store, request.clone(), create)?;
        store
            .commit(plain, removal.clone())
            .expect("ordinary removal");
        removal
    } else {
        granted(&store, request.clone(), create)?
    };
    let task = plan.next().execution().task;
    let history = store.history();
    release(&store, &plan);
    let mut cursor = None;
    let mut original = Vec::new();
    let mut expected = Vec::new();
    for phases in transitions {
        let (mut item, base) = store
            .next_deletion(history, cursor)
            .expect("work")
            .expect("item");
        cursor = Some(item.number);
        let lease = drain(history.profile, base);
        for &phase in *phases {
            let plan = DeletionPlan::cleanup(&item, phase).expect("transition");
            store
                .commit_cleanup(history, plan.clone(), &lease)
                .expect("apply");
            item = plan.next().clone();
        }
        original.push((item.member.key(), item.phase));
        let reported = match item.phase {
            Removed | Skipped => item.phase,
            Pending | Isolating | Isolated | Erasing | Unknown => Unknown,
        };
        expected.push((item.member.key(), reported));
    }
    assert_eq!(store.deletion_status(request.scope, task), Ok(original));
    store.backup(&copy)?;
    store.close()?;
    let store = SqliteStore::restore(&path, &copy, None, FixedClock)?;
    let current = store.history();
    assert_eq!(
        store.deletion_status(request.scope, task),
        Err(StoreFailure::WrongEpoch)
    );
    let scope = store.authorize(request.scope.principal)?;
    assert_eq!(store.deletion_status(scope, task), Ok(expected.clone()));
    let mark = store
        .recovery_watermark(current)
        .expect("watermark")
        .expect("barrier");
    assert_eq!(
        store.verify_inventory(
            current,
            mark,
            ProfileInventory {
                history: current,
                sessions: vec![],
                writers: vec![]
            }
        ),
        Ok(true)
    );
    assert!(matches!(store.next_deletion(current, None), Ok(None)));
    store.close()?;
    let store = SqliteStore::open(
        &path,
        crate::OpenMode::Existing {
            profile: current.profile,
            epoch: current.epoch,
        },
        FixedClock,
    )?;
    assert_eq!(store.deletion_status(scope, task), Ok(expected));
    assert!(matches!(store.next_deletion(current, None), Ok(None)));
    store.close()
}
