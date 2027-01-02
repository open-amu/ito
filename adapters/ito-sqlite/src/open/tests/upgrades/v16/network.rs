//! A larger connection allowance must never reinterpret the writer's old key.

use super::{Result, existing_mode, fixtures};
use crate::{SqliteStore, open::tests::profile::Time};
use ito_domain::{Binding, NetworkLimits, NetworkSettings, TaskId};
use ito_ports::{
    delivery::DeliveryStore,
    network::{
        NetworkAction, NetworkConnections, NetworkInspection, NetworkPhase, NetworkReadback,
        NetworkSessionStore, NetworkStage, NetworkStore, SessionPlan,
    },
    store::StoreFailure,
};

const OLD: &str = include_str!("../../fixtures/v16_connections.sql");

fn binding(store: &SqliteStore, serial: u64) -> Binding {
    let task = TaskId::new((11 << 32) | serial).expect("task");
    let facts = store
        .delivery_snapshot(store.history(), task)
        .expect("snapshot")
        .expect("writer");
    facts.task.writers().bindings().next().expect("binding")
}

fn observed(action: &NetworkAction) -> NetworkReadback {
    NetworkReadback {
        action: action.clone(),
        actual: action.settings(),
        dht_authorized: false,
        listening: false,
        port_mapping: false,
        connections: NetworkConnections::default(),
    }
}

fn fence(store: &SqliteStore, writer: Binding) -> NetworkAction {
    let snapshot = store
        .session_snapshot(store.history(), writer)
        .expect("prior");
    let prior = &snapshot.status.latest.as_ref().expect("old send").action;
    assert!(!observed(prior).matches(prior));
    assert!(
        SessionPlan::confirm(
            store.history(),
            &snapshot.policy,
            &snapshot.facts,
            &snapshot.status,
            &observed(prior)
        )
        .is_err()
    );
    let proof = NetworkInspection::Fenced(prior.clone());
    let replacement =
        SessionPlan::replace_fenced(&snapshot.facts, &snapshot.status, &proof).expect("replace");
    let next = &replacement.next().action;
    assert!(next.sequence > prior.sequence);
    assert_eq!(next.stage, NetworkStage::Prepare(NetworkSettings::CLOSED));
    store.commit_session(&replacement).expect("reserve");
    assert_eq!(
        store.commit_session(&replacement),
        Err(StoreFailure::StalePlan)
    );
    let snapshot = store
        .session_snapshot(store.history(), writer)
        .expect("pending");
    assert!(SessionPlan::replace_fenced(&snapshot.facts, &snapshot.status, &proof).is_err());
    let confirm = SessionPlan::confirm(
        store.history(),
        &snapshot.policy,
        &snapshot.facts,
        &snapshot.status,
        &observed(next),
    )
    .expect("fresh readback");
    store.commit_session(&confirm).expect("accept readback");
    next.clone()
}

#[test]
fn the_old_sixteen_connection_grant_never_becomes_a_larger_send_after_upgrade() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("upgrade.db");
    fixtures::v16_retired(&path)?.execute_batch(OLD)?;
    for _ in 0..2 {
        let store = SqliteStore::open(&path, existing_mode(), Time(1_767_225_600))?;
        let binding = binding(&store, 45);
        let origin = store
            .network_origin(store.history(), binding)
            .expect("original")
            .expect("prepared");
        let status = store
            .network_status(store.history(), binding)
            .expect("network");
        let row = status.latest.expect("activated");
        assert_eq!(
            origin.stage,
            NetworkStage::HistoricalPreparation(NetworkSettings::CLOSED)
        );
        assert_eq!(
            row.action.stage,
            NetworkStage::HistoricalActivation(origin.sequence, row.action.settings())
        );
        assert_eq!(
            row.action.settings().limits().expect("sent").connections(),
            16
        );
        assert_eq!(row.action.policy, origin.policy);
        assert_eq!(
            origin.policy.settings().limits(),
            NetworkLimits::new(Some(500), Some(65536), Some(8192))
        );
        assert_eq!(
            row.action.settings().limits(),
            NetworkLimits::new(Some(16), Some(65536), Some(8192))
        );
        assert_eq!(row.phase, NetworkPhase::Unverified);
        assert_eq!(row.overlap, NetworkSettings::CLOSED);
        store.writer.submit(false, |db| {
            let refused = db.execute(
                "UPDATE network_sessions SET phase='confirmed' WHERE slot='latest' AND binding_id=19",
                [],
            ).expect_err("old grant cannot be published");
            assert_eq!(refused.to_string(), "historical network grant");
            Ok(())
        })?;
        store.close()?;
    }
    Ok(())
}

#[test]
fn a_v16_grant_cannot_borrow_the_new_ceiling_during_preflight() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("corrupt.db");
    let incompatible = OLD.replace("session_connections=16", "session_connections=100");
    fixtures::v16_retired(&path)?.execute_batch(&incompatible)?;
    assert!(matches!(
        crate::open::writer(&path, existing_mode()),
        Err(crate::StoreError::Corrupt)
    ));
    assert!(
        !path
            .with_file_name("corrupt.db.before-v16.bak")
            .try_exists()?
    );
    Ok(())
}

#[test]
fn a_new_activation_needs_both_writers_fenced_and_fresh_observations() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("fresh.db");
    fixtures::v16_retired(&path)?.execute_batch(OLD)?;
    let store = SqliteStore::open(&path, existing_mode(), Time(1_767_225_600))?;
    let running = binding(&store, 45);
    let origin = store
        .network_origin(store.history(), running)
        .expect("origin")
        .expect("old");
    let prepared = fence(&store, running);
    let activate = || {
        let status = store
            .session_snapshot(store.history(), running)
            .expect("now");
        SessionPlan::activate(&status.facts, &status.status, &observed(&prepared))
    };
    assert!(activate().is_err());
    assert!(!fence(&store, binding(&store, 42)).needs_activation());
    let plan = activate().expect("fresh barrier");
    let next = &plan.next().action;
    assert_eq!(next.stage, NetworkStage::Activate(prepared.sequence));
    assert_eq!(next.settings().limits().expect("fresh").connections(), 100);
    store.commit_session(&plan).expect("issue");
    store.close()?;
    let store = SqliteStore::open(&path, existing_mode(), Time(1_767_225_600))?;
    let row = store
        .network_status(store.history(), running)
        .expect("status")
        .latest
        .expect("send");
    assert_eq!(row.action, *next);
    assert_eq!(
        store.network_origin(store.history(), running),
        Ok(Some(origin))
    );
    assert!(!row.action.needs_activation());
    assert_eq!(row.overlap, NetworkSettings::CLOSED);
    store.close()
}

#[test]
fn restoring_a_v16_copy_cannot_carry_a_grant_into_the_next_history() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("restore.db");
    fixtures::v16_retired(&path)?.execute_batch(OLD)?;
    let store = SqliteStore::open(&path, existing_mode(), Time(1_767_225_600))?;
    let writer = binding(&store, 45);
    let old = store.history();
    store.close()?;
    let copy = path.with_file_name("restore.db.before-v16.bak");
    let store = SqliteStore::restore(&path, &copy, None, Time(1_767_225_600))?;
    let current = store.history();
    assert_ne!(current, old);
    assert_eq!(
        store.network_policy(current).expect("intent").settings(),
        NetworkSettings::CLOSED
    );
    assert_eq!(
        store.network_origin(old, writer),
        Err(StoreFailure::WrongEpoch)
    );
    assert_eq!(store.network_origin(current, writer), Ok(None));
    store.close()?;
    let store = SqliteStore::open(
        &path,
        crate::OpenMode::Existing {
            profile: current.profile,
            epoch: current.epoch,
        },
        Time(1_767_225_600),
    )?;
    assert_eq!(store.network_origin(current, writer), Ok(None));
    assert_eq!(
        store.network_policy(current).expect("intent").settings(),
        NetworkSettings::CLOSED
    );
    store.close()
}
