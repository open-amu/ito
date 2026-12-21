//! A grant can outlive its reply. Neither a missing binding nor a prior
//! preflight can certify that the managed writer has closed its files.

use super::*;
use ito_domain::{InstanceEpoch, Task};
use ito_ports::{
    files::DrainLease,
    shutdown::{ShutdownProof, ShutdownStore, StoppedWriter},
};
use std::time::Duration;

fn grant(
    host: &Host,
    client: Client,
    receipt: Receipt,
    root: &Root,
) -> (Task, CreateAttempt, WriteHandle) {
    let ready = host.snapshot(client.scope, receipt.task);
    let attempt = CreateAttempt {
        execution: ready.execution(),
        number: Attempt::new(1).expect("first"),
    };
    let plan = plan_dispatch(&ready, attempt, Claim::held_by(&ready)).expect("eligible");
    let group = host
        .store
        .manifest(host.history, receipt.task)
        .expect("group");
    let lease = WriteLease::acquire(root, group).expect("exclusive writer");
    let sent = plan.next().clone();
    host.store
        .dispatch_files(host.history, plan, &lease)
        .expect("grant");
    (sent, attempt, lease.into_handle().1)
}

#[test]
fn a_dispatch_or_lost_create_reply_blocks_both_preflight_and_the_final_watermark() {
    for lost in [false, true] {
        let (db, host, client, _dir, root) = setup();
        let (receipt, _) = accepted(&host, client, &root);
        let history = host.history;
        // A pending request has no send right yet. An in-flight worker
        // can consume that right between preflight and the final commit.
        assert_eq!(host.store.check_writers(history, &[]), Ok(()));
        let (sent, attempt, mut writer) = grant(&host, client, receipt, &root);
        if lost {
            host.observe(&sent, CreateEvidence::OutcomeUnknown(attempt));
        }
        let before = db.totals();
        assert_eq!(
            host.store.check_writers(history, &[]),
            Err(StoreFailure::RecoveryRequired)
        );
        assert_eq!(
            host.store.finish_shutdown(history, Duration::from_secs(5)),
            Err(StoreFailure::RecoveryRequired)
        );
        writer
            .write_all(0, b"still live")
            .expect("writer still holds the group");
        assert_eq!(db.totals(), before);
        assert_eq!(counts(&db), (1, 2, 2));
        writer.close().expect("close");
        drop(host);
        let reopened = db.reopen();
        assert!(!reopened.store.previously_clean());
        assert_eq!(
            reopened.store.check_writers(history, &[]),
            Err(StoreFailure::RecoveryRequired)
        );
    }
}

#[test]
fn preflight_matches_every_writer_lifetime_to_its_own_root_in_any_order() {
    let (db, host, client, _dir, root) = setup();
    let history = host.history;
    let (one, group) = accepted(&host, client, &root);
    let dir = tempfile::tempdir().expect("second root");
    let other = Root::register(dir.path(), history.profile).expect("register second root");
    let two = host
        .files(&other)
        .create(client.create(2, 4, 5), &targets())
        .expect("second task");
    let second = host
        .store
        .manifest(history, two.task)
        .expect("second group");
    let (sent, attempt, first_handle) = grant(&host, client, one, &root);
    let unknown = host.observe(&sent, CreateEvidence::OutcomeUnknown(attempt));
    let left = Binding {
        attempt,
        id: BindingId::new(9).expect("first"),
    };
    let bound = host.observe(&unknown, CreateEvidence::Bound(left));
    let a = (left, group.root);
    assert_eq!(host.store.check_writers(history, &[a]), Ok(()));
    let (sent, attempt, other_handle) = grant(&host, client, two, &other);
    let right = Binding {
        attempt,
        id: BindingId::new(10).expect("second"),
    };
    let other_bound = host.observe(&sent, CreateEvidence::Bound(right));
    let b = (right, second.root);
    let before = db.totals();
    let check = |groups: &[_]| host.store.check_writers(history, groups);
    assert_eq!(check(&[b, a]), Ok(()));
    let unmatched = Err(StoreFailure::UnmatchedBinding);
    assert_eq!(check(&[]), unmatched);
    assert_eq!(check(&[a]), unmatched);
    assert_eq!(check(&[a, a]), unmatched);
    assert_eq!(check(&[a, b, a]), unmatched);
    let mut stale = left;
    stale.attempt.execution.session.epoch = InstanceEpoch::new(123).expect("other epoch");
    assert_eq!(check(&[(stale, a.1), b]), unmatched);
    stale = left;
    stale.attempt.number = Attempt::new(2).expect("other attempt");
    assert_eq!(check(&[(stale, a.1), b]), unmatched);
    assert_eq!(check(&[(left, b.1), b]), Err(StoreFailure::Unauthorized));
    assert_eq!(check(&[a, (right, a.1)]), Err(StoreFailure::Unauthorized));
    assert_eq!(check(&[a, b]), Ok(()));
    assert_eq!(db.totals(), before);

    first_handle.close().expect("first close");
    other_handle.close().expect("second close");
    let first_guard = DrainLease::acquire(&root, group).expect("first fence");
    let second_guard = DrainLease::acquire(&other, second).expect("second fence");
    let first = ShutdownProof::new(
        StoppedWriter {
            history,
            binding: left,
        },
        bound.revision(),
        None,
        &first_guard,
    )
    .expect("first proof");
    let second = ShutdownProof::new(
        StoppedWriter {
            history,
            binding: right,
        },
        other_bound.revision(),
        None,
        &second_guard,
    )
    .expect("second proof");
    let proofs = [first, second];
    let timeout = Duration::from_secs(5);
    assert_eq!(
        host.store.finish_managed(history, &proofs[..1], timeout),
        Err(StoreFailure::UnmatchedBinding)
    );
    assert_eq!(
        host.store.finish_managed(history, &proofs, timeout),
        Ok(true)
    );
    assert!(db.reopen().store.previously_clean());
}
