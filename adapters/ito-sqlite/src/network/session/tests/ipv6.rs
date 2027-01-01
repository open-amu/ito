//! An activation cannot acquire direct IPv6 by reinterpreting its old
//! preparation. Preserve the exact reply key until fenced replacement.

use super::*;
use crate::{
    Result, StoreError,
    network::{self, tests::validation::inject},
    open::writer,
};
use ito_domain::{NetworkCapability::Ipv6, NetworkDenial};
use ito_ports::network::{NetworkInspection, NetworkPhase, NetworkStage};

fn direct(path: &Path, activate_now: bool) -> Result<Binding> {
    let store = open(path);
    let current = store.network_policy(original()).expect("policy");
    let requested = NetworkSettings::new(
        [OutboundTcp, Ipv6].into(),
        NetworkLimits::new(Some(1), Some(i32::MAX as u32), Some(8192)).expect("profile budget"),
    )
    .expect("TCP");
    let plan = NetworkPlan::configure(
        original(),
        &current,
        requested,
        NetworkConditions::default(),
    )
    .expect("configure")
    .expect("new policy");
    store.commit_network(&plan).expect("save");
    let binding = bind(&store, 1);
    let prepared = send(&store, binding, SourcePrivacy::Public);
    if activate_now {
        store
            .commit_session(&confirm(&store, &prepared))
            .expect("publish");
        activate(&store, &prepared);
    }
    store.close()?;
    Ok(binding)
}

// TCP requested with IPv6. All ceilings passed, but the old listener
// prerequisite denied slot 13. Keep all other denials byte-for-byte.
const EARLIER: &str = "UPDATE network_sessions SET target_mask=1,
    decision=X'000101010101010101010101010f01',session_mask=session_mask&1";

#[test]
fn an_old_preparation_keeps_its_higher_physical_rate_but_loses_the_overlap_on_restart() -> Result<()>
{
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("overlap");
    let binding = direct(&path, true)?;
    let db = writer(&path, existing(original()))?;
    inject(
        &db,
        "advance_session_grant",
        &format!(
            "{EARLIER}; UPDATE network_sessions SET sequence=3,stage='prepare',
            prepared_sequence=NULL,driver_mask=8193,phase='pending',session_download=2147483646,
            overlap_mask=1,overlap_connections=1,overlap_download=2147483646,overlap_upload=8192
            WHERE slot='latest'"
        ),
    )?;
    mark_prior_sends(&db)?;
    network::validate(&db)?;
    let before_restart = network::session::frontier::load(&db, original(), binding)?;
    let retained = before_restart.latest.as_ref().expect("pending preparation");
    assert_eq!(retained.phase, NetworkPhase::Pending);
    assert_eq!(retained.overlap, retained.action.settings());
    assert_ne!(retained.overlap, NetworkSettings::CLOSED);
    assert_eq!(before_restart.published_settings(), NetworkSettings::CLOSED);
    assert!(!before_restart.covers(&retained.action));
    for damage in [
        "overlap_download=2147483645",
        "overlap_download=2147483647,session_download=2147483647",
        "overlap_mask=8193,session_mask=8193",
        "driver_mask=1",
    ] {
        db.execute_batch("SAVEPOINT damage")?;
        inject(
            &db,
            "advance_session_grant",
            &format!("UPDATE network_sessions SET {damage} WHERE slot='latest'"),
        )?;
        assert!(
            matches!(network::validate(&db), Err(StoreError::Corrupt)),
            "{damage}"
        );
        db.execute_batch("ROLLBACK TO damage; RELEASE damage")?;
    }
    drop(db);
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    let prior = status(&store, binding).latest.expect("lost reply");
    let physical = NetworkSettings::new(
        [OutboundTcp].into(),
        NetworkLimits::new(Some(1), Some(i32::MAX as u32 - 1), Some(8192)).expect("original rates"),
    )
    .expect("historical TCP");
    assert_eq!(
        prior.action.stage,
        NetworkStage::HistoricalPreparation(physical)
    );
    assert_eq!(prior.action.settings(), physical);
    assert_eq!(prior.phase, NetworkPhase::Unverified);
    assert_eq!(prior.overlap, NetworkSettings::CLOSED);
    assert!(!observed(&prior.action).matches(&prior.action));
    store.close()
}

#[test]
fn prior_ipv6_denials_require_a_fence_before_a_new_direct_activation() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    for (case, activate_now, rate) in [
        ("prepare", false, None),
        ("activation", true, None),
        ("prior-rate", true, Some(i32::MAX as u32 - 1)),
    ] {
        let path = dir.path().join(case);
        let binding = direct(&path, activate_now)?;
        let db = writer(&path, existing(original()))?;
        inject(&db, "advance_session_grant", EARLIER)?;
        if let Some(rate) = rate {
            inject(
                &db,
                "advance_session_grant",
                &format!("UPDATE network_sessions SET session_download={rate} WHERE slot='latest'"),
            )?;
        }
        mark_prior_sends(&db)?;
        network::validate(&db)?;
        drop(db);

        let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
        let origin = store
            .network_origin(original(), binding)
            .expect("origin")
            .expect("first");
        let snapshot = status(&store, binding);
        let record = snapshot.latest.as_ref().expect("latest");
        let action = &record.action;
        for send in [&origin, action] {
            assert_eq!(
                send.effective().denial(Ipv6),
                Some(NetworkDenial::RequiresListen)
            );
            assert_eq!(
                send.effective().settings().capabilities(),
                [OutboundTcp].into()
            );
            assert!(
                !observed(send).matches(send),
                "{case}: old grant became current"
            );
            assert!(!send.needs_activation());
        }
        assert_eq!(origin.settings(), NetworkSettings::CLOSED);
        assert_eq!(record.overlap, NetworkSettings::CLOSED);
        if activate_now {
            assert_eq!(record.phase, NetworkPhase::Unverified);
            assert_eq!(action.settings().capabilities(), [OutboundTcp].into());
            assert_eq!(
                action.settings().limits(),
                NetworkLimits::new(
                    Some(1),
                    Some(rate.unwrap_or(NetworkLimits::MAX_SESSION_RATE)),
                    Some(8192)
                )
            );
            assert_eq!(
                action.stage,
                NetworkStage::HistoricalActivation(origin.sequence, action.settings())
            );
        } else {
            assert_eq!(record.phase, NetworkPhase::Pending);
            assert_eq!(action, &origin);
        }
        let facts = facts(&store, binding);
        assert!(
            SessionPlan::issue(
                original(),
                &action.policy,
                &facts,
                binding,
                action.context,
                &snapshot
            )
            .expect("same command")
            .is_none()
        );
        assert!(
            SessionPlan::confirm(
                original(),
                &action.policy,
                &facts,
                &snapshot,
                &observed(action)
            )
            .is_err()
        );
        assert!(SessionPlan::activate(&facts, &snapshot, &observed(action)).is_err());
        let receipt = NetworkInspection::Fenced(action.clone());
        let replacement = SessionPlan::replace_fenced(&facts, &snapshot, &receipt).expect("closed");
        let next = &replacement.next().action;
        assert!(next.sequence > action.sequence);
        assert_eq!(next.stage, NetworkStage::Prepare(NetworkSettings::CLOSED));
        assert!(next.needs_activation());
        store.commit_session(&replacement).expect("replace");
        assert!(SessionPlan::replace_fenced(&facts, &status(&store, binding), &receipt).is_err());
        store
            .commit_session(&confirm(&store, next))
            .expect("publish fresh");
        let active = activate(&store, next);
        assert_eq!(active.settings().capabilities(), [OutboundTcp, Ipv6].into());
        assert!(observed(&active).matches(&active));
        store.close()?;

        let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
        assert_eq!(
            store.network_origin(original(), binding).expect("origin"),
            Some(origin)
        );
        assert_eq!(
            status(&store, binding).latest.expect("latest").action,
            active
        );
        store.close()?;
    }
    Ok(())
}

#[test]
fn an_old_ipv6_denial_cannot_be_mixed_with_a_new_target_or_an_unearned_budget() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("mixed");
    direct(&path, true)?;
    let db = writer(&path, existing(original()))?;
    for damage in [
        format!("{EARLIER} WHERE slot='origin'"),
        format!("{EARLIER} WHERE slot='latest'"),
        format!("{EARLIER}; UPDATE network_sessions SET target_mask=8193 WHERE slot='origin'"),
        format!(
            "{EARLIER}; UPDATE network_sessions SET decision=X'000101010101010101010101010001'"
        ),
        format!("{EARLIER}; UPDATE network_sessions SET session_mask=8193 WHERE slot='latest'"),
        format!(
            "{EARLIER}; UPDATE network_sessions SET session_download={} WHERE slot='latest'",
            NetworkLimits::MAX_SESSION_RATE + 1
        ),
        format!(
            "{EARLIER}; UPDATE network_sessions SET session_download=2147483646,
            session_upload=8191 WHERE slot='latest'"
        ),
        "UPDATE network_sessions SET session_download=2147483646 WHERE slot='latest'".to_owned(),
    ] {
        db.execute_batch("SAVEPOINT damage")?;
        inject(&db, "advance_session_grant", &damage)?;
        assert!(
            matches!(network::validate(&db), Err(StoreError::Corrupt)),
            "current format {damage}"
        );
        mark_prior_sends(&db)?;
        assert!(
            matches!(network::validate(&db), Err(StoreError::Corrupt)),
            "{damage}"
        );
        db.execute_batch("ROLLBACK TO damage; RELEASE damage")?;
    }
    network::validate(&db)
}

#[test]
fn a_different_binding_cannot_issue_an_old_denial_after_the_first_direct_grant() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("reversed");
    direct(&path, false)?;
    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    let second = bind(&store, 2);
    let later = send(&store, second, SourcePrivacy::Public);
    assert_eq!(later.sequence.get(), 2);
    store.close()?;
    let db = writer(&path, existing(original()))?;
    inject(
        &db,
        "advance_session_grant",
        &format!("{EARLIER} WHERE binding_id=2"),
    )?;
    assert!(matches!(network::validate(&db), Err(StoreError::Corrupt)));
    drop(db);
    assert!(matches!(
        writer(&path, existing(original())),
        Err(StoreError::Corrupt)
    ));
    Ok(())
}
