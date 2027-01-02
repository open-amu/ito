//! A source cannot vouch for another. Even a working public route
//! does not authenticate the encrypted tracker list.

use super::*;
use crate::{
    NetworkCapability::{self, *},
    announce::AnnounceResult,
    coordinator::Report,
    fixture,
    session::{Hold, Observation, RouteFact},
    status::{Recent, reason},
};
use ito_domain::{
    NetworkCapabilities, NetworkContext, NetworkLimits, NetworkPolicy, NetworkSettings,
    NetworkVersion, SourcePrivacy,
};
use std::time::Instant;

fn review<const N: usize>(id: u64, features: [NetworkCapability; N]) -> crate::EffectiveNetwork {
    let caps = NetworkCapabilities::ALL;
    let limits = NetworkLimits::new(Some(16), Some(65_536), Some(8_192)).expect("limits");
    NetworkPolicy::rebuild(
        NetworkVersion::new(id).expect("version"),
        NetworkSettings::new(features.into(), limits).expect("settings"),
        Default::default(),
    )
    .expect("policy")
    .evaluate(NetworkContext {
        build: caps,
        driver: caps,
        probe: caps,
        source: caps,
        user: caps,
        output_authorized: true,
        privacy: SourcePrivacy::Public,
    })
}

#[test]
fn an_independent_family_cannot_supply_an_unauthorized_or_unsubscribed_route() {
    use DhtStatus::{Active, Failed, Waiting};
    use ito_ports::network::PeerFamilies::{Dual, Ipv4, Ipv6};
    let status = [Some(Active), Some(Failed)];
    assert_eq!(health(Ipv4, status), Some(Active));
    assert_eq!(health(Ipv6, status), Some(Failed));
    assert_eq!(health(Dual, status), Some(Active));
    assert_eq!(health(Ipv6, [Some(Active), None]), None);
    assert_eq!(health(Ipv4, [Some(Failed), Some(Active)]), Some(Failed));
    assert_eq!(health(Dual, [Some(Failed), Some(Waiting)]), Some(Waiting));
    assert_eq!(health(Dual, [Some(Failed), Some(Failed)]), Some(Failed));
    assert_eq!(health(Dual, [Some(Failed), None]), Some(Failed));
    assert_eq!(health(Dual, [None, Some(Active)]), Some(Active));
}

#[test]
fn a_listener_without_discovery_sources_does_not_report_a_search() {
    let (_, task, binding) = fixture::confirmed(1);
    let now = Instant::now();
    let mut sample = Observation::transferring(&task, binding, now);
    sample.network = Some(review(2, [Listen]));
    let active = crate::Listening::Active {
        port: 4101,
        utp: false,
        mapping: crate::Mapping::Off,
    };
    sample.listening = active;
    let report = Report::Live(Hold::default(), RouteFact::Active(None), sample);
    let mut result = reason::status(&task, report, now);
    current(&mut result, None);
    assert_eq!(result.discovery, Discovery::Off);
    assert_eq!(result.listening, active);
    assert_eq!(result.network.expect("listener").denial(Listen), None);
}

#[test]
fn a_verified_mapping_neither_needs_nor_supplies_tracker_authentication() {
    let (_, task, binding) = fixture::confirmed(1);
    let now = Instant::now();
    let mut sample = Observation::transferring(&task, binding, now);
    sample.network = Some(review(2, [Listen, PortMapping, HttpTracker]));
    sample.listening = crate::Listening::Active {
        port: 4101,
        utp: false,
        mapping: crate::Mapping::Active,
    };
    for (tracker, expected, visible) in [
        (Some(AnnounceResult::Authenticating), Discovery::Off, false),
        (
            Some(AnnounceResult::Keys),
            Discovery::Failed(DiscoveryIssue::Keys),
            false,
        ),
        (None, Discovery::Active, true),
    ] {
        let report = Report::Live(Hold::default(), RouteFact::Active(tracker), sample.clone());
        let mut result = reason::status(&task, report, now);
        current(&mut result, None);
        assert_eq!(result.listening, sample.listening);
        assert_eq!(result.discovery, expected);
        assert_eq!(result.network.is_some(), visible);
    }
}

#[test]
fn a_working_source_wins_but_never_supplies_tracker_credentials() {
    use AnnounceResult::{Authenticating, Failed, Keys};
    use Discovery::{Active, Waiting};
    let (_, task, binding) = fixture::confirmed(1);
    let now = Instant::now();
    let mut sample = Observation::transferring(&task, binding, now);
    sample.network = Some(review(2, [OutboundTcp, Dht, HttpTracker]));
    let pending = Waiting(Duration::ZERO);
    let site = Discovery::Failed(DiscoveryIssue::Site);
    let keys = Discovery::Failed(DiscoveryIssue::Keys);
    for (tracker, service, expected, visible) in [
        (Some(Authenticating), DhtStatus::Failed, pending, false),
        (Some(Authenticating), DhtStatus::Active, Active, false),
        (Some(Keys), DhtStatus::Active, Active, false),
        (Some(Keys), DhtStatus::Failed, keys, false),
        (Some(Failed), DhtStatus::Active, Active, true),
        (Some(Failed), DhtStatus::Failed, site, true),
        (Some(Failed), DhtStatus::Waiting, pending, true),
        (None, DhtStatus::Failed, Active, true),
    ] {
        let report = Report::Live(Hold::default(), RouteFact::Active(tracker), sample.clone());
        let mut result = reason::status(&task, report, now);
        current(&mut result, Some(service));
        assert_eq!(result.discovery, expected, "{tracker:?} {service:?}");
        assert_eq!(result.network.is_some(), visible);
    }
}

#[test]
fn a_bootstrap_wait_does_not_become_active_when_a_reader_is_late() {
    let (_, task, binding) = fixture::confirmed(1);
    let now = Instant::now();
    let mut sample = Observation::transferring(&task, binding, now);
    sample.network = Some(review(2, [OutboundTcp, Dht]));
    let report = Report::Live(Hold::default(), RouteFact::Active(None), sample);
    let mut recent = Recent::default();
    recent.publish(&task, report, now);
    let later = recent.since(&mut 0)[0].at(now + Duration::from_secs(60));
    for (service, expected) in [
        (None, Discovery::Waiting(Duration::ZERO)),
        (Some(DhtStatus::Waiting), Discovery::Waiting(Duration::ZERO)),
        (Some(DhtStatus::Active), Discovery::Active),
        (
            Some(DhtStatus::Failed),
            Discovery::Failed(DiscoveryIssue::Dht),
        ),
    ] {
        let mut result = later;
        current(&mut result, service);
        assert_eq!(result.discovery, expected);
    }
}

#[test]
fn pex_must_be_negotiated_under_this_policy_and_still_fresh_at_delivery() {
    let (_, task, binding) = fixture::confirmed(1);
    let sampled = Instant::now();
    for (version, enabled) in [(2, true), (3, true), (2, false)] {
        let mut facts = Observation::transferring(&task, binding, sampled);
        facts.network = Some(if enabled {
            review(version, [OutboundTcp, Pex, HttpTracker])
        } else {
            review(version, [OutboundTcp, HttpTracker])
        });
        facts.negotiated(NetworkVersion::new(2).expect("original policy"));
        let route = RouteFact::Active(Some(AnnounceResult::Failed));
        let report = Report::Live(Hold::default(), route, facts);
        let mut recent = Recent::default();
        recent.publish(&task, report.clone(), sampled + Duration::from_secs(2));
        let latest = recent.since(&mut 0)[0];
        for elapsed in [2999, 3000] {
            let now = sampled + Duration::from_millis(elapsed);
            let expected = if enabled && version == 2 && elapsed < 3000 {
                Discovery::Active
            } else {
                Discovery::Failed(DiscoveryIssue::Site)
            };
            for mut status in [reason::status(&task, report.clone(), now), latest.at(now)] {
                current(&mut status, Some(DhtStatus::Active));
                assert_eq!(status.discovery, expected, "{version} {enabled} {elapsed}");
            }
        }
        let mut stale = latest.at(sampled + Duration::from_millis(2999));
        super::super::recent::expire(&mut stale, sampled + Duration::from_secs(3));
        current(&mut stale, None);
        assert_eq!(stale.discovery, Discovery::Failed(DiscoveryIssue::Site));
        assert_eq!(stale.traffic.expect("sample").peers, None);
    }
}
