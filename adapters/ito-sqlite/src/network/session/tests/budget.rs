//! The SQL trigger and cold validation must independently enforce the
//! aggregate cap even when each binding's assignment is valid on its own.

use super::*;
use crate::{
    Result, StoreError,
    network::{self, session::write},
};
use ito_domain::NetworkCapability::{HttpTracker, HttpsTracker, UdpTracker};
use ito_ports::store::StoreFailure;
use rusqlite::ErrorCode;

#[test]
fn an_individually_valid_activation_must_not_duplicate_a_profile_allocation() -> Result<()> {
    for trackers in [
        [ito_domain::NetworkCapability::Listen].into(),
        [OutboundTcp, HttpTracker, UdpTracker].into(),
        [OutboundTcp, HttpsTracker].into(),
        [OutboundTcp, ito_domain::NetworkCapability::Dht].into(),
        [OutboundTcp, ito_domain::NetworkCapability::Pex].into(),
    ] {
        verify_allocation(trackers, Some(2048), Some(1024))?;
    }
    Ok(())
}

#[test]
fn either_finite_rate_still_refuses_a_second_full_reservation() -> Result<()> {
    let route = [OutboundTcp, HttpTracker].into();
    verify_allocation(route, Some(2048), None)?;
    verify_allocation(route, None, Some(1024))
}

fn verify_allocation(
    trackers: NetworkCapabilities,
    down: Option<u32>,
    up: Option<u32>,
) -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let store = SqliteStore::open(&dir.path().join("tracker.db"), create(), FixedClock)?;
    let current = store.network_policy(store.history).expect("policy");
    let requested = NetworkSettings::new(
        trackers,
        NetworkLimits::new(Some(500), down, up).expect("profile limits"),
    )
    .expect("settings");
    let plan = NetworkPlan::configure(
        store.history,
        &current,
        requested,
        NetworkConditions::default(),
    )
    .expect("configure")
    .expect("new version");
    store.commit_network(&plan).expect("save policy");
    let a = bind(&store, 1);
    let b = bind(&store, 2);
    let prepared = [a, b].map(|binding| {
        let action = send(&store, binding, SourcePrivacy::Public);
        store
            .commit_session(&confirm(&store, &action))
            .expect("prepare");
        action
    });
    // Connections still fit. The first allocation already reserves each
    // of the finite rates in this policy.
    let first = activate(&store, &prepared[0]);
    let allocation = first.settings().limits().expect("live");
    assert!(allocation.connections() * 2 <= requested.limits().expect("profile").connections());
    let next = activation(&store, &prepared[1]);
    assert_eq!(
        store.commit_session(&next),
        Err(StoreFailure::QuotaExceeded)
    );
    store.writer.submit(false, move |db| {
        let error = write::apply(db, false, next.next()).expect_err("trigger");
        assert!(matches!(error, StoreError::Database(ref e)
            if e.sqlite_error_code() == Some(ErrorCode::ConstraintViolation)));
        network::validate(db)?;
        db.execute_batch("SAVEPOINT damage; DROP TRIGGER guard_tracker_budget")?;
        write::apply(db, false, next.next())?;
        assert!(matches!(network::validate(db), Err(StoreError::Corrupt)));
        db.execute_batch("ROLLBACK TO damage; RELEASE damage")?;
        network::validate(db)
    })
}
