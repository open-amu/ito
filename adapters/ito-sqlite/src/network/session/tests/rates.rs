//! A recorded physical assignment keeps its old ceiling across an upgrade.
//! It can neither supply a new readback nor authorize another send.

use super::*;
use crate::{
    Result, StoreError,
    network::{self, tests::validation::inject},
    open::writer,
};
use ito_ports::network::{NetworkPhase, NetworkStage};

#[test]
fn reopening_preserves_the_previous_maximum_without_renewing_its_activation() -> Result<()> {
    let dir = crate::fixture::tempdir()?;
    let path = dir.path().join("prior-ceiling.db");
    let store = open(&path);
    let current = store.network_policy(original()).expect("policy");
    let maximum = i32::MAX as u32;
    let requested = NetworkSettings::new(
        [OutboundTcp].into(),
        NetworkLimits::new(Some(1), Some(maximum), Some(8192)).expect("profile budget"),
    )
    .expect("TCP");
    let plan = NetworkPlan::configure(
        original(),
        &current,
        requested,
        NetworkConditions::default(),
    )
    .expect("configure")
    .expect("new limits");
    store.commit_network(&plan).expect("save");
    let binding = bind(&store, 1);
    let prepared = send(&store, binding, SourcePrivacy::Public);
    store
        .commit_session(&confirm(&store, &prepared))
        .expect("publish");
    let active = activate(&store, &prepared);
    let rate = NetworkLimits::MAX_SESSION_RATE;
    assert_eq!(
        active.settings().limits(),
        NetworkLimits::new(Some(1), Some(rate), Some(8192))
    );
    store.close()?;

    let db = writer(&path, existing(original()))?;
    let replace = |download: u32| {
        inject(
            &db,
            "advance_session_grant",
            &format!("UPDATE network_sessions SET session_download={download} WHERE slot='latest'"),
        )
    };
    replace(rate + 1)?;
    mark_prior_sends(&db)?;
    assert!(matches!(network::validate(&db), Err(StoreError::Corrupt)));
    replace(maximum - 1)?;
    network::validate(&db)?;
    let before_restart = network::session::frontier::load(&db, original(), binding)?;
    let retained = before_restart.latest.as_ref().expect("stored confirmation");
    assert_eq!(retained.phase, NetworkPhase::Confirmed);
    assert_eq!(before_restart.published, Some(retained.action.sequence));
    assert_ne!(retained.action.settings(), NetworkSettings::CLOSED);
    assert_eq!(before_restart.published_settings(), NetworkSettings::CLOSED);
    assert!(!before_restart.covers(&retained.action));
    drop(db);

    let store = SqliteStore::open(&path, existing(original()), FixedClock)?;
    let prior = status(&store, binding).latest.expect("prior activation");
    let physical = prior.action.settings();
    assert_eq!(
        physical.limits(),
        NetworkLimits::new(Some(1), Some(maximum - 1), Some(8192))
    );
    assert_eq!(prior.action.policy.settings(), requested);
    assert_eq!(prior.action.sequence, active.sequence);
    assert_eq!(
        prior.action.stage,
        NetworkStage::HistoricalActivation(prepared.sequence, physical)
    );
    assert_eq!(prior.phase, NetworkPhase::Unverified);
    assert_eq!(prior.overlap, NetworkSettings::CLOSED);
    assert!(!observed(&prior.action).matches(&prior.action));
    let mut clipped = observed(&prior.action);
    clipped.actual = active.settings();
    assert!(!clipped.matches(&prior.action));
    let mut old_prepare = prior.action.clone();
    old_prepare.stage = NetworkStage::Prepare(physical);
    assert!(!old_prepare.within_session_budget());
    assert!(!observed(&old_prepare).matches(&old_prepare));
    store.close()
}
