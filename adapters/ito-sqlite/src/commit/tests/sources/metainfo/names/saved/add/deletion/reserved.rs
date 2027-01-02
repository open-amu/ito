//! A pending allocation appears in the reviewed set but can never
//! authorize removal of an object found later at the same spelling.

use super::*;
use core::num::NonZeroU128;
use ito_ports::files::MaterializationStore;

#[test]
fn removal_freezes_an_unconfirmed_member_as_skipped_before_release() -> Result<()> {
    let (dir, mode, request, create) = example();
    let path = dir.path().join("profile.db");
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let mut pending = payload(3, "Album/c");
    pending.saved.as_mut().expect("reserved").inode = None;
    let (request, plan) = prepare_with(&store, request, create, pending.clone())?;
    let task = plan.next().execution().task;
    let (_, _, files) = store.deletion_review(request.scope, task).expect("review");
    assert!(files[1] == pending);
    let receipt = store
        .commit_deletion(request.clone(), plan.clone(), &files)
        .expect("delete");
    for observed in [None, NonZeroU128::new(22)] {
        assert_eq!(
            store.materialize(&managed(), &pending, observed),
            Err(StoreFailure::StalePlan)
        );
    }
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    let status = vec![
        (DeletionKey::Payload(file(1)), DeletionPhase::Pending),
        (DeletionKey::Payload(file(3)), DeletionPhase::Skipped),
        (DeletionKey::Internal(0), DeletionPhase::Pending),
        (DeletionKey::Internal(1), DeletionPhase::Pending),
    ];
    assert_eq!(
        store.deletion_status(request.scope, task),
        Ok(status.clone())
    );
    release(&store, &plan);
    store.close()?;
    let store = SqliteStore::open(&path, mode, FixedClock)?;
    assert_eq!(store.deletion_status(request.scope, task), Ok(status));
    assert_eq!(store.commit_deletion(request, plan, &files), Ok(receipt));
    let (first, _) = store
        .next_deletion(store.history(), None)
        .expect("head")
        .expect("file");
    let (next, _) = store
        .next_deletion(store.history(), Some(first.number))
        .expect("after")
        .expect("internal");
    assert_eq!(first.member.key(), DeletionKey::Payload(file(1)));
    assert_eq!(next.member.key(), DeletionKey::Internal(0));
    store.close()
}
