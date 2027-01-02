//! Terminal release is conditional, atomic and leaves replayable tombstones.

use super::*;
use ito_contracts::Offline;

#[test]
fn a_failed_release_preserves_the_claim_and_success_allows_a_different_owner() {
    let db = Database::temporary();
    let backup = Database::temporary();
    let host = db.create();
    let client = host.client(1);
    let first = host.service.submit(client.create(1, 2, 3)).expect("create");
    let remove = client.remove(2, first.task, first.control_version);
    let receipt = host.service.submit(remove.clone()).expect("remove");
    let before = host.snapshot(client.scope, first.task);
    let proposed = CommitPlan::release(&before).expect("no dispatch");
    assert!(matches!(
        host.store.commit_transition(host.history, proposed),
        Err(StoreError::InvalidPlan)
    ));
    let connection = rusqlite::Connection::open(db.path()).expect("fault injection");
    connection
        .execute_batch(
            "CREATE TRIGGER skip_release BEFORE DELETE ON claims BEGIN SELECT RAISE(IGNORE); END;",
        )
        .expect("install");
    assert_eq!(
        host.recovery(&Offline).release(first.task),
        Err(WorkerError::Storage(StoreFailure::Corrupt))
    );
    assert_eq!(db.totals().claims, 1);
    assert_eq!(db.totals().events, 2);
    assert_eq!(host.snapshot(client.scope, first.task), before);
    connection
        .execute_batch("DROP TRIGGER skip_release")
        .expect("remove fault");
    assert!(
        host.recovery(&Offline)
            .release(first.task)
            .expect("release")
    );
    assert!(
        !host
            .recovery(&Offline)
            .release(first.task)
            .expect("idempotent")
    );
    assert_eq!(db.totals().claims, 0);
    let tombstone = host.snapshot(client.scope, first.task);
    assert!(tombstone.is_released());
    assert_eq!(tombstone.control_version(), receipt.control_version);
    assert_eq!(tombstone.revision().get(), receipt.revision.get() + 1);
    let second = host
        .service
        .submit(client.create(3, 4, 3))
        .expect("new owner");
    let owner = host.snapshot(client.scope, second.task);
    assert_eq!(host.service.submit(remove), Ok(receipt));
    assert!(
        !host
            .recovery(&Offline)
            .release(first.task)
            .expect("do not free another claim")
    );
    assert_eq!(
        host.store
            .delivery_snapshot(host.history, first.task)
            .expect("read")
            .expect("tombstone")
            .claim,
        Claim::held_by(&owner)
    );
    host.store.backup(&backup.path()).expect("backup");
    host.close();
    let restored = backup.restore();
    let renewed = restored.client(1);
    assert_eq!(restored.snapshot(renewed.scope, first.task), tombstone);
    assert!(
        restored
            .snapshot(renewed.scope, second.task)
            .frozen_after_restore()
    );
}
