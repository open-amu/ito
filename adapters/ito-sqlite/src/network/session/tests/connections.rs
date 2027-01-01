//! The request, its local reduction and a physical grant have distinct
//! lifetimes. A release of local capacity never confers a send right.

mod interruption;

use super::*;
use crate::{
    Result, StoreError,
    network::{
        self,
        tests::validation::{inject, rejected},
    },
    open::writer,
};
use ito_domain::{NetworkDenial, TaskLimits};
use ito_ports::network::NetworkStage;

fn reduce(store: &SqliteStore, available: u32) -> NetworkPolicy {
    let current = store.network_policy(original()).expect("read");
    let request = NetworkLimits::default().with_handle_limit(available);
    let settings = NetworkSettings::new([OutboundTcp].into(), request).expect("host intent");
    let plan = NetworkPlan::configure(original(), &current, settings, NetworkConditions::default())
        .expect("valid")
        .expect("change");
    store.commit_network(&plan).expect("policy");
    plan.next().clone()
}

#[test]
fn zero_capacity_closes_a_live_writer_and_a_new_budget_cannot_skip_its_readback() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("zero.db");
    let store = open(&path);
    let policy = reduce(&store, 9);
    let binding = bind(&store, 1);
    let first = send(&store, binding, SourcePrivacy::Public);
    store
        .commit_session(&confirm(&store, &first))
        .expect("confirm");
    let active = activate(&store, &first);
    assert_eq!(
        active.settings().limits(),
        NetworkLimits::new(Some(9), None, None)
    );
    let blocked = reduce(&store, 0);
    let zero = send(&store, binding, SourcePrivacy::Public);
    assert_eq!(zero.settings(), NetworkSettings::CLOSED);
    assert_eq!(
        zero.effective().denial(OutboundTcp),
        Some(NetworkDenial::Handles)
    );
    assert!(!zero.needs_activation());
    let late = confirm(&store, &zero);
    store.commit_session(&late).expect("closed");
    store.close()?;
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    let request = blocked.settings().limits().expect("intent");
    assert_eq!(request.requested_connections(), 500);
    assert_eq!(request.connections(), 0);
    assert_eq!(request.handle_limit(), Some(0));
    assert_eq!(store.network_policy(original()), Ok(blocked));
    let origin = store
        .network_origin(original(), binding)
        .expect("read")
        .expect("origin");
    assert_eq!(origin, first);
    assert_eq!(origin.policy, policy);
    assert_eq!(status(&store, binding).latest.expect("latest").action, zero);
    reduce(&store, 500);
    assert!(store.commit_session(&late).is_err());
    let reopened = send(&store, binding, SourcePrivacy::Public);
    assert_eq!(
        reopened.stage,
        NetworkStage::Prepare(NetworkSettings::CLOSED)
    );
    assert!(
        SessionPlan::activate(
            &facts(&store, binding),
            &status(&store, binding),
            &observed(&reopened)
        )
        .is_err()
    );
    store
        .commit_session(&confirm(&store, &reopened))
        .expect("new observation");
    assert_eq!(
        activate(&store, &reopened).settings().limits(),
        NetworkLimits::new(Some(TaskLimits::DEFAULT_CONNECTIONS), None, None)
    );
    store.close()
}

#[test]
fn a_damaged_cutover_cannot_turn_an_old_preparation_into_a_larger_current_one() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("cut.db");
    let store = open(&path);
    configure(&store, 500);
    let writer_id = bind(&store, 1);
    send(&store, writer_id, SourcePrivacy::Public);
    store.close()?;
    let db = writer(&path, existing(original()))?;
    mark_prior_sends(&db)?;
    network::validate(&db)?;
    drop(db);
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    let prior = status(&store, writer_id).latest.expect("record").action;
    assert_eq!(
        prior.stage,
        NetworkStage::HistoricalPreparation(NetworkSettings::CLOSED)
    );
    store.writer.submit(false, |db| {
        inject(
            db,
            "protect_network_cutover",
            "UPDATE network_cutover SET last_sequence=0",
        )
    })?;
    let damaged = ito_ports::store::StoreFailure::Corrupt;
    assert_eq!(store.network_status(original(), writer_id), Err(damaged));
    assert_eq!(store.network_origin(original(), writer_id), Err(damaged));
    assert_eq!(store.session_snapshot(original(), writer_id), Err(damaged));
    assert!(matches!(
        store.read(network::validate),
        Err(StoreError::Corrupt)
    ));
    store.close()?;
    assert!(matches!(
        writer(&path, existing(original())),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}

#[test]
fn neither_slot_can_lose_the_original_connection_request_or_claim_an_older_format() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("forged.db");
    let store = open(&path);
    reduce(&store, 497);
    let binding = bind(&store, 1);
    let first = send(&store, binding, SourcePrivacy::Public);
    store
        .commit_session(&confirm(&store, &first))
        .expect("prepared");
    store.writer.submit(false, |db| {
        for count in [101, 200, 201] {
            let sql = format!(
                "UPDATE network_sessions SET phase='pending',stage='activate',
              sequence=2,prepared_sequence=1,session_mask=1,session_connections={count},
              session_download=4294967295,session_upload=4294967295 WHERE slot='latest'"
            );
            rejected(db, &sql);
        }
        Ok(())
    })?;
    activate(&store, &first);
    store.close()?;
    let db = writer(&path, existing(original()))?;
    for slot in ["origin", "latest"] {
        for damage in [
            "requested_connections=NULL",
            "requested_connections=0",
            "requested_connections=496",
            "requested_connections=501",
            "connection_limit=0",
            "connection_limit=501",
            "session_connections=16",
        ] {
            let sql = format!("UPDATE network_sessions SET {damage} WHERE slot='{slot}'");
            rejected(&db, &sql);
            db.execute_batch("SAVEPOINT damage")?;
            inject(&db, "advance_session_grant", &sql)?;
            assert!(
                matches!(network::validate(&db), Err(StoreError::Corrupt)),
                "{damage}"
            );
            db.execute_batch("ROLLBACK TO damage; RELEASE damage")?;
        }
    }
    rejected(&db, "DELETE FROM network_cutover");
    rejected(
        &db,
        "INSERT OR REPLACE INTO network_cutover SELECT * FROM network_cutover",
    );
    for damage in [
        "last_sequence=1",
        "last_sequence=2",
        "last_sequence=3",
        "max_connections=201",
        "default_connections=99",
        "max_rate=1",
        "digest=zeroblob(32)",
    ] {
        let sql = format!("UPDATE network_cutover SET {damage}");
        rejected(&db, &sql);
        db.execute_batch("SAVEPOINT damage")?;
        inject(&db, "protect_network_cutover", &sql)?;
        assert!(
            matches!(network::validate(&db), Err(StoreError::Corrupt)),
            "{damage}"
        );
        db.execute_batch("ROLLBACK TO damage; RELEASE damage")?;
    }
    network::validate(&db)
}
