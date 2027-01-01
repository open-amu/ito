//! Keep the SQL representation independent of Rust enum order and verify
//! exact reconstruction without changing the task projection or cursor.

use super::{FixedClock, configure, create, existing, first, original, settings};
use crate::{Result, SqliteStore};
use ito_domain::{
    NetworkCapabilities, NetworkCapability, NetworkConditions, NetworkLimits, NetworkPolicy,
    NetworkSettings,
};
use ito_ports::{
    network::{NetworkPlan, NetworkStore},
    store::StoreFailure,
};

#[test]
fn an_open_policy_can_leave_one_rate_unbounded_without_losing_the_other() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("mixed.db");
    let db = crate::open::writer(&path, create())?;
    db.execute(
        "UPDATE network_policy SET network_version=2, capabilities=1,
            connection_limit=5, requested_connections=5, download_limit=4294967295, upload_limit=2147483647",
        [],
    )?;
    crate::network::validate(&db)?;
    drop(db);
    let db = crate::open::writer(&path, existing(original()))?;
    let maximum = Some(i32::MAX as u32);
    assert_eq!(
        crate::network::record::load(&db)?.settings().limits(),
        NetworkLimits::new(Some(5), None, maximum)
    );
    db.execute(
        "UPDATE network_policy SET network_version=3, download_limit=2147483647, upload_limit=4294967295",
        [],
    )?;
    crate::network::validate(&db)?;
    assert_eq!(
        crate::network::record::load(&db)?.settings().limits(),
        NetworkLimits::new(Some(5), maximum, None)
    );
    Ok(())
}

#[test]
fn each_fixed_bit_and_both_endpoints_of_every_budget_survive_round_trip() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let store = SqliteStore::open(&dir.path().join("profile.db"), create(), FixedClock)?;
    let mut current = NetworkPolicy::initial();
    let assignments = [
        (1, NetworkCapability::OutboundTcp),
        (2, NetworkCapability::Utp),
        (4, NetworkCapability::Listen),
        (8, NetworkCapability::PortMapping),
        (16, NetworkCapability::HttpTracker),
        (32, NetworkCapability::UdpTracker),
        (64, NetworkCapability::HttpsTracker),
        (128, NetworkCapability::Dht),
        (256, NetworkCapability::Pex),
        (512, NetworkCapability::LocalDiscovery),
        (1024, NetworkCapability::LocalNetwork),
        (2048, NetworkCapability::WebSeed),
        (4096, NetworkCapability::Proxy),
        (8192, NetworkCapability::Ipv6),
        (16384, NetworkCapability::PeerEncryption),
    ];
    assert_eq!(assignments.len(), NetworkCapability::ALL.len());
    for (bit, capability) in assignments {
        for bound in [1, i32::MAX as u32] {
            let limits =
                NetworkLimits::new(Some(bound), Some(bound), Some(bound)).expect("exact endpoint");
            let requested = NetworkSettings::new(NetworkCapabilities::from([capability]), limits)
                .expect("one capability");
            let edit = configure(
                original(),
                &current,
                requested,
                NetworkConditions::default(),
            );
            assert_eq!(store.commit_network(&edit), Ok(()));
            current = edit.next().clone();
            assert_eq!(store.network_policy(original()), Ok(current.clone()));
            store.read(|db| {
                assert!(
                    db.prepare(
                        "SELECT 1 FROM network_policy WHERE capabilities=?1 AND connection_limit=?2
                     AND download_limit=?2 AND upload_limit=?2",
                    )?
                    .exists((bit, bound))?
                );
                Ok(())
            })?;
        }
    }
    Ok(())
}

#[test]
fn budgets_flags_and_conditions_round_trip_without_creating_task_events() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("profile.db");
    let history = original();
    let store = SqliteStore::open(&path, create(), FixedClock)?;
    assert_eq!(store.network_policy(history), Ok(NetworkPolicy::initial()));
    let start = first(history);
    assert_eq!(store.commit_network(&start), Ok(()));
    let mut current = start.next().clone();
    store.read(|db| {
        assert!(
            db.prepare(
                "SELECT 1 FROM network_policy WHERE network_version=2 AND capabilities=32767
               AND connection_limit=1 AND download_limit=2147483647 AND upload_limit=123",
            )?
            .exists([])?
        );
        Ok(())
    })?;

    let subset =
        NetworkCapabilities::from([NetworkCapability::OutboundTcp, NetworkCapability::Dht]);
    let partial =
        NetworkSettings::new(subset, settings().limits().expect("limits")).expect("subset");
    for conditions in [
        NetworkConditions {
            metered: true,
            ..Default::default()
        },
        NetworkConditions {
            low_battery: true,
            ..Default::default()
        },
        NetworkConditions {
            paused: true,
            ..Default::default()
        },
        NetworkConditions {
            switching: true,
            ..Default::default()
        },
    ] {
        let change = configure(history, &current, partial, conditions);
        assert_eq!(store.commit_network(&change), Ok(()));
        current = change.next().clone();
        assert_eq!(store.network_policy(history), Ok(current.clone()));
        assert_eq!(store.commit_network(&change), Err(StoreFailure::StalePlan));
        assert_eq!(
            NetworkPlan::configure(history, &current, partial, conditions),
            Ok(None)
        );
    }
    store.close()?;
    let reopened = SqliteStore::open(&path, existing(history), FixedClock)?;
    assert_eq!(reopened.network_policy(history), Ok(current.clone()));
    reopened.read(|db| {
        assert!(
            db.prepare(
                "SELECT 1 FROM network_policy WHERE network_version=6 AND capabilities=129
             AND metered=0 AND low_battery=0 AND paused=0 AND switching=1",
            )?
            .exists([])?
        );
        Ok(())
    })?;
    let close = configure(
        history,
        &current,
        NetworkSettings::CLOSED,
        NetworkConditions::default(),
    );
    assert_eq!(reopened.commit_network(&close), Ok(()));
    assert_eq!(reopened.network_policy(history), Ok(close.next().clone()));
    assert_eq!(close.next().network_version().get(), 7);
    reopened.read(|db| {
        assert!(
            db.prepare(
                "SELECT 1 FROM event_cursor WHERE high_water=0 AND NOT EXISTS(SELECT 1 FROM tasks)
             AND NOT EXISTS(SELECT 1 FROM operations)",
            )?
            .exists([])?
        );
        Ok(())
    })
}
