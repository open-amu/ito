//! Record offers without a socket so denied origins, lost families and
//! busy batches can be checked separately from connection timing.

use super::*;
use std::net::{Ipv4Addr, Ipv6Addr};

const PUBLIC: Mode = Mode::Trackers(SourcePrivacy::Public);
fn sequence(value: u64) -> NetworkSequence {
    NetworkSequence::new(value).expect("grant")
}
fn peer(port: u16) -> SocketAddr {
    (Ipv4Addr::new(8, 8, 8, 8), port).into()
}

fn offered(
    list: &mut PublicCandidates,
    grant: u64,
    caps: NetworkCapabilities,
    families: PeerFamilies,
) -> Vec<SocketAddr> {
    let mut offered = Vec::new();
    list.offer(sequence(grant), caps, families, |_, peers| {
        offered.extend_from_slice(peers);
        Ok(PeerAdmission::Accepted)
    })
    .expect("observed grant");
    offered
}

#[test]
fn keeping_the_roster_does_not_repeat_accepted_dials_or_consume_pending_peers() {
    let mut list = PublicCandidates::default();
    list.install(PUBLIC, None);
    list.remember(sequence(1), PeerOrigin::Https, &[peer(2301)]);
    list.remember(sequence(2), PeerOrigin::Https, &[peer(2302)]);
    list.retain_offers(sequence(2), sequence(4));
    list.retain_offers(sequence(4), sequence(5));
    assert_eq!(
        offered(&mut list, 5, NetworkCapabilities::ALL, PeerFamilies::Ipv4),
        [peer(2301)]
    );
    assert!(offered(&mut list, 5, NetworkCapabilities::ALL, PeerFamilies::Ipv4).is_empty());
    assert_eq!(
        offered(&mut list, 6, NetworkCapabilities::ALL, PeerFamilies::Ipv4),
        [peer(2302), peer(2301)]
    );
}

#[test]
fn one_origin_crosses_pages_without_replaying_a_successful_prefix() {
    let mut list = PublicCandidates::default();
    list.install(PUBLIC, None);
    let peers: Vec<_> = (1024..1224).map(peer).collect();
    for page in peers.chunks(128) {
        list.remember(sequence(1), PeerOrigin::Pex, page);
        list.remember(sequence(1), PeerOrigin::Dht, page);
    }
    let mut accepted = Vec::new();
    let latest: Vec<_> = peers.iter().copied().rev().collect();
    let result = list.offer(
        sequence(2),
        NetworkCapabilities::ALL,
        PeerFamilies::Ipv4,
        |source, page| {
            assert!(matches!(source, PeerOrigin::Pex));
            if accepted.is_empty() {
                assert_eq!(page, &latest[..128]);
                accepted.extend_from_slice(page);
                Ok(PeerAdmission::Accepted)
            } else {
                assert_eq!(page, &latest[128..]);
                Err(DriverError::Pending)
            }
        },
    );
    assert_eq!(result, Err(DriverError::Pending));
    list.retain_offers(sequence(2), sequence(3));
    list.discard_candidates(PeerOrigin::Dht);
    accepted.extend(offered(
        &mut list,
        3,
        NetworkCapabilities::ALL,
        PeerFamilies::Ipv4,
    ));
    assert_eq!(accepted, latest);
    assert!(offered(&mut list, 3, NetworkCapabilities::ALL, PeerFamilies::Ipv4).is_empty());
    list.discard_candidates(PeerOrigin::Pex);
    assert!(offered(&mut list, 4, NetworkCapabilities::ALL, PeerFamilies::Ipv4).is_empty());
}

#[test]
fn newest_distinct_candidates_survive_and_are_offered_once_per_grant() {
    let mut list = PublicCandidates::default();
    list.install(PUBLIC, None);
    let cap = NetworkLimits::MAX_SESSION_CONNECTIONS as usize;
    let peers: Vec<_> = (1024..).take(cap + 1).map(peer).collect();
    for page in peers[..cap].chunks(MAX_TRACKER_PEERS) {
        list.remember(sequence(1), PeerOrigin::Http, page);
    }
    list.remember(sequence(1), PeerOrigin::Http, &[peers[0], peers[cap]]);
    let grant = |list: &mut PublicCandidates, number| {
        offered(list, number, NetworkCapabilities::ALL, PeerFamilies::Ipv4)
    };
    assert!(grant(&mut list, 1).is_empty());
    let actual = grant(&mut list, 2);
    assert_eq!(actual.len(), cap);
    assert_eq!(actual[..2], [peers[cap], peers[0]]);
    assert!(!actual.contains(&peers[1]));
    assert!(grant(&mut list, 2).is_empty());
    assert_eq!(grant(&mut list, 3), actual);
}

#[test]
fn private_and_unverified_writers_and_multicast_never_supply_a_replacement() {
    for privacy in [
        SourcePrivacy::Private,
        SourcePrivacy::Unknown,
        SourcePrivacy::DeclaredPublic,
        SourcePrivacy::Public,
    ] {
        let mut list = PublicCandidates::default();
        list.install(Mode::Trackers(privacy), None);
        if privacy != SourcePrivacy::Public {
            list.remember(sequence(1), PeerOrigin::Https, &[peer(2400)]);
        }
        list.remember(sequence(1), PeerOrigin::Multicast, &[peer(2401)]);
        list.install(PUBLIC, None);
        assert!(offered(&mut list, 2, NetworkCapabilities::ALL, PeerFamilies::Ipv4).is_empty());
    }
}

#[test]
fn each_change_of_proxy_drops_every_old_candidate_even_after_withdrawal() {
    let a = ProxyEndpoint::new(1080);
    let b = ProxyEndpoint::new(1081);
    for (from, to) in [(None, a), (a, None), (a, b), (a, a)] {
        let mut list = PublicCandidates::default();
        list.install(PUBLIC, from);
        list.remember(sequence(1), PeerOrigin::Https, &[peer(2400)]);
        list.install(PUBLIC, to);
        let actual = offered(&mut list, 2, NetworkCapabilities::ALL, PeerFamilies::Ipv4);
        assert_eq!(actual.len(), usize::from(from == to));
    }
}

#[test]
fn every_offer_rechecks_origin_address_and_both_family_limits() {
    use NetworkCapability::*;
    let mut list = PublicCandidates::default();
    list.install(PUBLIC, None);
    let v6: SocketAddr = (
        Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111),
        2048,
    )
        .into();
    list.remember(sequence(1), PeerOrigin::Https, &[peer(2048), peer(1), v6]);
    list.remember(sequence(1), PeerOrigin::Dht, &[peer(2049)]);
    list.remember(sequence(1), PeerOrigin::Pex, &[peer(2050)]);
    let tracker = [HttpsTracker].into();
    assert_eq!(
        offered(&mut list, 2, tracker, PeerFamilies::Dual),
        [peer(2048)]
    );
    assert_eq!(
        offered(
            &mut list,
            3,
            [HttpsTracker, Ipv6].into(),
            PeerFamilies::Ipv4
        ),
        [peer(2048)]
    );
    assert_eq!(
        offered(&mut list, 4, NetworkCapabilities::ALL, PeerFamilies::Ipv6),
        [v6]
    );
    assert_eq!(
        offered(&mut list, 5, [Dht, Pex].into(), PeerFamilies::Dual),
        [peer(2049), peer(2050)]
    );
}

#[test]
fn busy_retries_only_the_undelivered_batch() {
    let mut list = PublicCandidates::default();
    list.install(PUBLIC, None);
    list.remember(sequence(1), PeerOrigin::Https, &[peer(2048)]);
    list.remember(sequence(1), PeerOrigin::Http, &[peer(2049)]);
    let result = list.offer(
        sequence(2),
        NetworkCapabilities::ALL,
        PeerFamilies::Dual,
        |source, _| {
            if matches!(source, PeerOrigin::Https) {
                Ok(PeerAdmission::Accepted)
            } else {
                Err(DriverError::Pending)
            }
        },
    );
    assert_eq!(result, Err(DriverError::Pending));
    assert_eq!(
        offered(&mut list, 2, NetworkCapabilities::ALL, PeerFamilies::Dual),
        [peer(2049)]
    );
}

#[test]
fn losing_a_dht_route_preserves_other_sources_for_the_same_address() {
    use NetworkCapability::*;
    for first in [true, false] {
        let mut list = PublicCandidates::default();
        list.install(PUBLIC, None);
        for is_dht in [first, !first] {
            if is_dht {
                list.remember(sequence(1), PeerOrigin::Dht, &[peer(2048), peer(2050)]);
            } else {
                list.remember(sequence(1), PeerOrigin::Https, &[peer(2048)]);
            }
        }
        assert_eq!(
            offered(&mut list, 2, [HttpsTracker].into(), PeerFamilies::Ipv4),
            [peer(2048)]
        );
        let both = offered(&mut list, 3, [Dht, HttpsTracker].into(), PeerFamilies::Ipv4);
        assert_eq!(both, [peer(2048), peer(2050)]);
        assert_eq!(
            offered(&mut list, 4, [Dht].into(), PeerFamilies::Ipv4).len(),
            2
        );
        list.discard_candidates(PeerOrigin::Dht);
        assert_eq!(
            offered(&mut list, 5, NetworkCapabilities::ALL, PeerFamilies::Ipv4),
            [peer(2048)]
        );
        assert!(offered(&mut list, 6, [Dht].into(), PeerFamilies::Ipv4).is_empty());
    }
}

#[test]
fn a_replacement_grant_reoffers_shared_addresses_under_a_surviving_origin() {
    use NetworkCapability::*;
    for closed in [false, true] {
        let mut list = PublicCandidates::default();
        list.install(PUBLIC, None);
        list.remember(
            sequence(1),
            PeerOrigin::Dht,
            &[peer(2048), peer(2049), peer(2050)],
        );
        list.remember(sequence(1), PeerOrigin::Pex, &[peer(2049)]);
        list.remember(sequence(1), PeerOrigin::Http, &[peer(2050)]);
        if closed {
            list.discard_candidates(PeerOrigin::Dht);
        }
        list.install(PUBLIC, None);
        let mut wire = Vec::new();
        let caps = [Dht, Pex, HttpTracker].into();
        list.offer(sequence(2), caps, PeerFamilies::Ipv4, |origin, batch| {
            wire.extend(batch.iter().map(|peer| (*peer, capability(origin))));
            Ok(PeerAdmission::Accepted)
        })
        .expect("reactivated");
        assert!(offered(&mut list, 2, caps, PeerFamilies::Ipv4).is_empty());
        assert_eq!(wire.len(), if closed { 2 } else { 3 });
        // The native roster sees one offer per address on a new grant.
        // Losing DHT must never retract an address also known through PEX.
        list.discard_candidates(PeerOrigin::Dht);
        wire.retain(|(_, origin)| *origin != Some(Dht));
        assert_eq!(
            wire,
            [(peer(2050), Some(HttpTracker)), (peer(2049), Some(Pex))]
        );
        assert_eq!(
            offered(&mut list, 3, caps, PeerFamilies::Ipv4),
            [peer(2050), peer(2049)]
        );
    }
}
