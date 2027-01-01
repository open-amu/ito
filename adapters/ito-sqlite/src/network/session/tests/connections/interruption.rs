//! Stop the issuer while the expansion is in the WAL, after commit
//! before delivery, or after delivery before accepting the readback.

use super::*;
use crate::open::{TARGET, interrupt_test, wait_for_kill};
use ito_ports::network::NetworkPhase;

#[derive(Clone, Copy, PartialEq)]
enum Before {
    Commit,
    Delivery,
    Reply,
}

fn issue_until(path: &Path, cut: Before) -> Result<()> {
    let store = open(path);
    reduce(&store, 9);
    let writer = bind(&store, 1);
    let prepared = send(&store, writer, SourcePrivacy::Public);
    store
        .commit_session(&confirm(&store, &prepared))
        .expect("prepared");
    let active = activate(&store, &prepared);
    reduce(&store, 500);
    let next = send(&store, writer, SourcePrivacy::Public);
    assert_eq!(next.stage, NetworkStage::Prepare(active.settings()));
    store
        .commit_session(&confirm(&store, &next))
        .expect("intersection");
    let wider = activation(&store, &next);
    assert_eq!(wider.next().action.sequence.get(), 4);
    if cut == Before::Commit {
        store.close()?;
        let mut db = crate::open::writer(path, existing(original()))?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        network::session::commit(&tx, original(), &wider)?;
        tx.cache_flush()?;
        assert!(std::fs::metadata(path.with_extension("db-wal"))?.len() > 32);
        return wait_for_kill();
    }
    store
        .commit_session(&wider)
        .expect("commit before delivery");
    if cut == Before::Reply {
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let observer = std::thread::spawn(move || {
            let issued = receive.recv().expect("dispatch");
            observed(&issued)
        });
        send.send(wider.next().action.clone()).expect("deliver");
        let reply = observer.join().expect("readback");
        assert!(reply.matches(&wider.next().action));
        let snapshot = store.session_snapshot(original(), writer).expect("sent");
        let confirmation = SessionPlan::confirm(
            original(),
            &snapshot.policy,
            &snapshot.facts,
            &snapshot.status,
            &reply,
        )
        .expect("readback has not been saved");
        assert_eq!(confirmation.next().phase, NetworkPhase::Confirmed);
        assert_eq!(
            snapshot.status.latest.expect("pending").phase,
            NetworkPhase::Pending
        );
    }
    wait_for_kill()
}

fn interrupt(cut: Before, test: &str) -> Result<()> {
    if let Some(target) = std::env::var_os(TARGET) {
        return issue_until(Path::new(&target), cut);
    }
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("send.db");
    let module = module_path!().split_once("::").expect("module").1;
    interrupt_test(&path, &format!("{module}::{test}"))?;
    for _ in 0..2 {
        let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
        let task = store.read(|db| {
            let id: u64 = db.query_row("SELECT task_id FROM tasks", [], |row| row.get(0))?;
            Ok(ito_domain::TaskId::new(id).expect("identity"))
        })?;
        let facts = store
            .delivery_snapshot(original(), task)
            .expect("task")
            .expect("writer");
        let binding = facts.task.writers().bindings().next().expect("binding");
        let prior = store
            .network_origin(original(), binding)
            .expect("first")
            .expect("issued");
        assert_eq!(prior.sequence.get(), 1);
        assert_eq!(
            prior.policy.settings().limits(),
            Some(NetworkLimits::default().with_handle_limit(9))
        );
        let status = status(&store, binding);
        let row = status.latest.as_ref().expect("retained");
        let action = &row.action;
        assert_eq!(
            action.policy.settings().limits(),
            Some(NetworkLimits::default())
        );
        assert_eq!(row.phase, NetworkPhase::Unverified);
        assert_eq!(row.overlap, NetworkSettings::CLOSED);
        assert_eq!(status.published.expect("readback").get(), 3);
        assert!(!status.settled);
        let (sequence, connections) = if cut == Before::Commit {
            (3, 9)
        } else {
            (4, 100)
        };
        assert_eq!(action.sequence.get(), sequence);
        assert_eq!(status.last_issued, Some(action.sequence));
        assert_eq!(
            action.settings().limits(),
            NetworkLimits::new(Some(connections), None, None)
        );
        assert!(
            SessionPlan::issue(
                original(),
                &action.policy,
                &facts,
                binding,
                action.context,
                &status
            )
            .expect("same request")
            .is_none()
        );
        assert!(SessionPlan::activate(&facts, &status, &observed(action)).is_err());
        store.close()?;
    }
    Ok(())
}

#[test]
fn death_in_the_wal_keeps_the_narrower_preparation_without_a_live_grant() -> Result<()> {
    interrupt(
        Before::Commit,
        "death_in_the_wal_keeps_the_narrower_preparation_without_a_live_grant",
    )
}

#[test]
fn death_before_delivery_preserves_the_send_but_drops_its_overlap() -> Result<()> {
    interrupt(
        Before::Delivery,
        "death_before_delivery_preserves_the_send_but_drops_its_overlap",
    )
}

#[test]
fn death_before_reply_commit_preserves_the_same_key_for_inspection_only() -> Result<()> {
    interrupt(
        Before::Reply,
        "death_before_reply_commit_preserves_the_same_key_for_inspection_only",
    )
}
