//! The SQL guards and the cold reader must independently reject an
//! inconsistent identity, eligibility decision, overlap, or publication.

use super::*;
use crate::{
    Result, StoreError,
    network::{
        self,
        tests::validation::{inject, rejected},
    },
    open::writer,
};
use ito_domain::DomainError;

fn pending(path: &Path) -> Result<()> {
    let store = open(path);
    let binding = bind(&store, 1);
    send(&store, binding, SourcePrivacy::Public);
    store.close()
}

#[test]
fn a_confirmation_can_only_change_the_phase_of_the_exact_latest_action() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    pending(&path)?;
    let db = writer(&path, existing(original()))?;
    for sql in [
        "DELETE FROM network_sessions",
        "UPDATE network_sessions SET phase='unverified' WHERE slot='latest'",
        "INSERT OR REPLACE INTO bindings SELECT * FROM bindings",
        "UPDATE bindings SET attempt=attempt+1",
        "INSERT OR REPLACE INTO network_sessions SELECT * FROM network_sessions",
        "UPDATE network_sessions SET sequence=2 WHERE slot='origin'",
        "UPDATE network_sessions SET sequence=3 WHERE slot='latest'",
        "UPDATE network_sessions SET sequence=2, probe_mask=32768 WHERE slot='latest'",
        "UPDATE network_sessions SET sequence=2, overlap_mask=1 WHERE slot='latest'",
        "UPDATE network_sessions SET phase='confirmed', privacy='private' WHERE slot='latest'",
        "UPDATE network_sessions SET phase='confirmed', output_authorized=0 WHERE slot='latest'",
        "UPDATE network_sessions SET phase='confirmed', decision=zeroblob(15) WHERE slot='latest'",
        "UPDATE network_sessions SET phase='confirmed', user_mask=0 WHERE slot='latest'",
        "UPDATE network_sessions SET phase='confirmed', budget_shares=2 WHERE slot='latest'",
        "UPDATE network_sessions SET sequence=2, budget_shares=2 WHERE slot='latest'",
        "UPDATE network_publication SET published=1",
        "INSERT OR REPLACE INTO network_publication SELECT * FROM network_publication",
        "DELETE FROM network_publication",
    ] {
        rejected(&db, sql);
    }
    db.execute("UPDATE bindings SET active=0", [])?;
    rejected(&db, "UPDATE bindings SET active=1");
    rejected(
        &db,
        "INSERT OR REPLACE INTO bindings SELECT * FROM bindings",
    );
    network::validate(&db)
}

#[test]
fn reopening_rejects_a_different_divisor_for_the_same_policy_version() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    pending(&path)?;
    let db = writer(&path, existing(original()))?;
    inject(
        &db,
        "guard_network_policy",
        "UPDATE network_policy SET budget_shares=2",
    )?;
    assert!(matches!(network::validate(&db), Err(StoreError::Corrupt)));
    drop(db);
    assert!(matches!(
        writer(&path, existing(original())),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}

#[test]
fn a_well_formed_schema_does_not_make_contradictory_session_facts_valid() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    pending(&path)?;
    let db = writer(&path, existing(original()))?;
    for change in [
        "sequence=0",
        "network_version=3",
        "task_revision=100",
        "control_version=2",
        "phase='unknown'",
        "build_mask=32768",
        "driver_mask=32768",
        "probe_mask=32768",
        "source_mask=32768",
        "user_mask=32768",
        "privacy='unspecified'",
        "output_authorized=2",
        "decision=zeroblob(15)",
        "decision=zeroblob(14)",
        "session_connections=3",
        "session_connections=17",
        "target_mask=1",
        "explicit_peers=0",
        "stage='unknown'",
        "prepared_sequence=1",
        "session_mask=1,session_connections=4,session_download=2048,session_upload=1024",
        "overlap_mask=1,overlap_connections=10,overlap_download=1,overlap_upload=1",
    ] {
        db.execute_batch("SAVEPOINT damage")?;
        inject(
            &db,
            "advance_network_session",
            &format!("UPDATE network_sessions SET {change} WHERE slot='latest'"),
        )?;
        assert!(
            matches!(network::validate(&db), Err(StoreError::Corrupt)),
            "{change}"
        );
        db.execute_batch("ROLLBACK TO damage; RELEASE damage")?;
    }
    network::validate(&db)?;
    for (guard, damage) in [
        (
            "guard_network_publication",
            "UPDATE network_publication SET published=1",
        ),
        (
            "guard_network_publication",
            "UPDATE network_publication SET published=2",
        ),
        (
            "retain_network_publication",
            "DELETE FROM network_publication",
        ),
        (
            "retain_network_session",
            "DELETE FROM network_sessions WHERE slot='latest'",
        ),
        (
            "retain_network_session",
            "DELETE FROM network_sessions WHERE slot='origin'",
        ),
        (
            "advance_network_session",
            "UPDATE network_sessions SET decision=zeroblob(15)",
        ),
        (
            "advance_network_session",
            "UPDATE network_sessions SET network_version=3",
        ),
        (
            "advance_network_session",
            "UPDATE network_sessions SET connection_limit=5",
        ),
    ] {
        db.execute_batch("SAVEPOINT damage")?;
        inject(&db, guard, damage)?;
        assert!(
            matches!(network::validate(&db), Err(StoreError::Corrupt)),
            "{damage}"
        );
        db.execute_batch("ROLLBACK TO damage; RELEASE damage")?;
    }
    inject(
        &db,
        "guard_network_publication",
        "UPDATE network_publication SET published=1",
    )?;
    drop(db);
    assert!(matches!(
        writer(&path, existing(original())),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}

#[test]
fn the_last_sequence_is_valid_but_no_wider_or_recycled_assignment_is_possible() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let store = open(&path);
    let binding = bind(&store, 1);
    send(&store, binding, SourcePrivacy::Unknown);
    store.close()?;
    let db = writer(&path, existing(original()))?;
    inject(
        &db,
        "advance_network_session",
        "UPDATE network_sessions SET sequence=9223372036854775807 WHERE slot='latest'",
    )?;
    drop(db);
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    let snapshot = store
        .session_snapshot(original(), binding)
        .expect("last sequence");
    assert_eq!(
        snapshot.status.last_issued.expect("issued").get(),
        i64::MAX as u64
    );
    assert_eq!(
        SessionPlan::issue(
            original(),
            &snapshot.policy,
            &snapshot.facts,
            binding,
            context(SourcePrivacy::Public),
            &snapshot.status
        ),
        Err(DomainError::VersionExhausted)
    );
    let last = snapshot.status.latest.expect("pending").action;
    store
        .commit_session(&confirm(&store, &last))
        .expect("last readback still possible");
    assert_eq!(status(&store, binding).published, Some(last.sequence));
    Ok(())
}
