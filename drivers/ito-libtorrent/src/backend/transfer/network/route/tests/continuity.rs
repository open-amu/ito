//! A queue or preference edit can keep the same physical roster, but
//! the new sequence still requires its own inspection before any dial.

use super::*;
use ito_domain::TaskLimits;
use ito_ports::files::FilePreference;

fn pair() -> (NetworkAction, NetworkAction) {
    let mut old = query(2);
    old.stage = NetworkStage::Activate(query(1).sequence);
    let mut next = query(3);
    next.stage = NetworkStage::Prepare(old.settings());
    next.revision = Revision::new(4).expect("revision");
    next.control_version = ControlVersion::new(2).expect("control");
    next.transfer.continuous_from = Some(old.control_version);
    (old, next)
}

fn verified(old: &NetworkAction) -> Route {
    let mut route = Route::default();
    route.install(old.clone(), false);
    route.inspect(
        old.clone(),
        Some(old.settings()),
        false,
        NetworkConnections::default(),
    );
    assert!(route.authorizes(old));
    route
}

#[test]
fn a_verified_writer_can_keep_its_roster_when_only_order_or_preference_changed() {
    let (old, mut next) = pair();
    let route = verified(&old);
    assert!(route.permits(&next));
    next.transfer.first = FilePreference::from_bytes([1; 32]);
    assert!(route.permits(&next));
    next.transfer.limits = TaskLimits::new(Some(8), None, None).expect("above allocation");
    assert!(route.permits(&next));
}

#[test]
fn no_lost_or_inhibited_installation_can_carry_authority_across_an_edit() {
    let (old, next) = pair();
    let mut route = Route::default();
    assert!(!route.permits(&next));
    route.install(old.clone(), false);
    assert!(!route.permits(&next));
    route.inspect(
        old.clone(),
        Some(open()),
        false,
        NetworkConnections::default(),
    );
    assert!(route.permits(&next));
    route.inspect(old.clone(), None, false, NetworkConnections::default());
    assert!(!route.permits(&next));
    let mut route = verified(&old);
    assert!(route.inhibit());
    assert!(!route.permits(&next));
}

#[test]
fn keeping_a_private_site_still_revokes_the_previous_sequence_until_new_readback() {
    use NetworkCapability::{HttpsTracker, OutboundTcp};
    let (mut old, mut next) = pair();
    let private = NetworkSettings::new(
        [OutboundTcp, HttpsTracker].into(),
        open().limits().expect("limits"),
    )
    .expect("private site");
    old.policy = NetworkPolicy::initial()
        .configure(private, Default::default())
        .expect("policy")
        .expect("changed");
    old.context.privacy = SourcePrivacy::Private;
    next.policy = old.policy.clone();
    next.stage = NetworkStage::Prepare(private);
    next.context = old.context;
    let mut route = verified(&old);
    assert!(route.may_start(old.control_version));
    assert!(route.permits(&next));
    route.fence(next.sequence);
    route.install(next.clone(), false);
    assert!(!route.authorizes(&old));
    assert!(!route.authorizes(&next));
    assert!(!route.may_start(next.control_version));
    assert_eq!(
        route.inspect(
            old.clone(),
            Some(private),
            false,
            NetworkConnections::default()
        ),
        NetworkInspection::Pending
    );
    assert!(!route.authorizes(&next));
    route.inspect(
        next.clone(),
        Some(private),
        false,
        NetworkConnections::default(),
    );
    assert!(route.authorizes(&next));
    assert!(route.may_start(next.control_version));
    assert!(!route.may_start(old.control_version));
    assert!(!route.authorizes(&old));
    let mut later = next.clone();
    later.sequence = NetworkSequence::new(5).expect("next sequence");
    later.control_version = ControlVersion::new(4).expect("control");
    later.revision = Revision::new(6).expect("revision");
    assert!(route.permits(&later));
    later.transfer.continuous_from = Some(next.control_version);
    assert!(!route.permits(&later));
}

#[test]
fn only_the_matching_readback_can_resume_discovery_after_an_edit() {
    use NetworkCapability::{Dht, OutboundTcp, Pex};
    let (mut old, mut next) = pair();
    let open = NetworkSettings::new(
        [OutboundTcp, Dht, Pex].into(),
        open().limits().expect("limits"),
    )
    .expect("discovery");
    old.policy = NetworkPolicy::initial()
        .configure(open, Default::default())
        .expect("policy")
        .expect("changed");
    next.policy = old.policy.clone();
    next.stage = NetworkStage::Prepare(open);
    let mut route = verified(&old);
    assert_eq!(route.discovery(), Some(open.capabilities()));
    assert!(route.permits(&next));
    route.fence(next.sequence);
    route.install(next.clone(), false);
    assert!(route.discovery().is_none());
    route.inspect(old, Some(open), false, NetworkConnections::default());
    assert!(route.discovery().is_none());
    route.inspect(next, Some(open), false, NetworkConnections::default());
    assert_eq!(route.discovery(), Some(open.capabilities()));
    assert!(route.inhibit());
    assert!(route.discovery().is_none());
}

#[test]
fn a_same_policy_cannot_substitute_a_different_listener_or_proxy() {
    use super::super::super::ingress::{policy, same_endpoints};
    use crate::ListenerConfig;
    use ito_domain::NetworkCapability::{Listen, OutboundTcp, Proxy};
    use ito_ports::network::ProxyEndpoint;
    use std::num::NonZeroU32;

    let (_, mut next) = pair();
    let limits = open().limits().expect("limits");
    let listener = |port| {
        ListenerConfig::new("11.0.0.1".parse().expect("IPv4"), NonZeroU32::MIN, port)
            .expect("listener")
    };
    let old = listener(4381);
    let other = listener(4382);
    next.stage = NetworkStage::Prepare(
        NetworkSettings::new([Listen, OutboundTcp].into(), limits).expect("listen"),
    );
    let pinned = policy(Some(&old), &next).expect("policy");
    assert!(same_endpoints(&next, Some(&old), pinned, None, None));
    assert!(!same_endpoints(&next, Some(&other), pinned, None, None));
    assert!(!same_endpoints(&next, None, pinned, None, None));
    assert!(!same_endpoints(&next, Some(&old), None, None, None));
    next.stage = NetworkStage::Prepare(
        NetworkSettings::new([Proxy, OutboundTcp].into(), limits).expect("proxy"),
    );
    let proxy = ProxyEndpoint::new(1080);
    assert!(same_endpoints(&next, None, None, proxy, proxy));
    assert!(!same_endpoints(
        &next,
        None,
        None,
        proxy,
        ProxyEndpoint::new(1081)
    ));
    assert!(!same_endpoints(&next, None, None, proxy, None));
    assert!(!same_endpoints(&next, None, pinned, proxy, proxy));
}

#[test]
fn changing_limits_or_evidence_cannot_keep_a_prior_grant() {
    let (old, next) = pair();
    let route = verified(&old);
    let mut changed = next.clone();
    changed.transfer.limits = TaskLimits::new(Some(2), None, None).expect("narrower");
    changed.stage = NetworkStage::Prepare(changed.effective().settings());
    assert!(!route.permits(&changed));
    // Even unchanged ceilings do not turn a partial preparation into
    // authority for the complete old roster.
    changed.transfer.limits = TaskLimits::default();
    assert!(!route.permits(&changed));
    let mut changed = next.clone();
    changed.transfer.continuous_from = None;
    assert!(!route.permits(&changed));
    let mut changed = next.clone();
    changed.context.source = [NetworkCapability::OutboundTcp].into();
    assert!(!route.permits(&changed));
    let mut changed = next.clone();
    changed.binding.id = BindingId::new(2).expect("replacement writer");
    assert!(!route.permits(&changed));
    let mut changed = next.clone();
    changed.history.epoch = StoreEpoch::new(2).expect("new history");
    assert!(!route.permits(&changed));
    let mut changed = next.clone();
    changed.stage = NetworkStage::Activate(old.sequence);
    assert!(!route.permits(&changed));
    let mut changed = next.clone();
    changed.stage = NetworkStage::Prepare(NetworkSettings::CLOSED);
    assert!(!route.permits(&changed));
    let mut changed = next.clone();
    changed.revision = old.revision;
    assert!(!route.permits(&changed));
    let mut changed = next;
    changed.sequence = old.sequence;
    assert!(!route.permits(&changed));
}
