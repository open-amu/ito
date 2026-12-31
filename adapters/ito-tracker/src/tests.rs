//! Only static answers are supplied here. No test can send a discovery
//! request to a real tracker, even with a stale or malicious cache.

mod withdrawal;

use super::*;
use endpoint::verify_peer;
use ito_ports::network::{
    TrackerEvent,
    TrackerProtocol::{Http, Udp},
};
use std::{
    cell::Cell,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
};

pub(super) fn sample(protocol: TrackerProtocol) -> Announce {
    Announce {
        privacy: ito_domain::SourcePrivacy::Public,
        port: None,
        proxy: None,
        families: ito_ports::network::PeerFamilies::Ipv4,
        protocol,
        info_hash: [0xa5; 20],
        peer_id: [0x2f; 20],
        key: 0x1a2b3c4d,
        downloaded: 1 << 33,
        uploaded: 11,
        left: 87,
        event: TrackerEvent::Started,
        num_want: 16,
    }
}

#[test]
fn private_site_refusal_does_not_reclassify_local_configuration_or_cancellation() {
    let direct = Client::new(MAX_TIMEOUT).expect("client");
    let mut request = sample(TrackerProtocol::Https);
    request.privacy = ito_domain::SourcePrivacy::Private;
    let blocked = "https://[::1]/announce";
    let check = |request: &Announce, current| direct.announce(blocked, request, &|| current).err();
    assert_eq!(check(&request, true), Some(TrackerError::Unavailable));
    assert_eq!(check(&request, false), Some(TrackerError::Cancelled));
    assert_eq!(
        direct
            .announce("https://tracker.invalid", &request, &|| true)
            .err(),
        Some(TrackerError::Forbidden)
    );
    request.proxy = ProxyEndpoint::new(1080);
    assert_eq!(check(&request, true), Some(TrackerError::Forbidden));
    request.proxy = None;
    request.num_want = u16::MAX;
    assert_eq!(check(&request, true), Some(TrackerError::Limit));
}

struct Answers(Vec<Ipv4Addr>);

#[test]
fn a_proxy_never_uses_a_direct_resolver_in_either_construction_order() {
    struct Direct;
    impl Resolver for Direct {
        fn lookup(&self, _: &str, _: &mut [Ipv4Addr; MAX_DNS_ANSWERS]) -> Result<usize> {
            panic!("system lookup via a proxy")
        }
    }

    let mut request = sample(Http);
    let proxy = ProxyEndpoint::new(1080).expect("local proxy");
    request.proxy = Some(proxy);
    let client = || Client::new(MAX_TIMEOUT).expect("client");
    for proxied in [
        client()
            .with_proxy(proxy)
            .with_direct_resolver(Arc::new(Direct)),
        client()
            .with_direct_resolver(Arc::new(Direct))
            .with_proxy(proxy),
    ] {
        assert_eq!(
            proxied
                .announce("http://tracker.invalid/", &request, &|| true)
                .err(),
            Some(TrackerError::Unavailable)
        );
        assert_eq!(proxied.active.load(Ordering::Relaxed), 0);
    }
}

#[test]
fn a_pending_resolution_returns_busy_without_proving_a_private_site_failure() {
    struct Pending;

    impl Resolver for Pending {
        fn lookup(&self, _: &str, _: &mut [Ipv4Addr; MAX_DNS_ANSWERS]) -> Result<usize> {
            Err(TrackerError::Busy)
        }
    }

    let client = Client::new(MAX_TIMEOUT)
        .expect("client")
        .with_resolver(Arc::new(Pending));
    for privacy in [SourcePrivacy::Public, SourcePrivacy::Private] {
        let mut request = sample(Http);
        request.privacy = privacy;
        assert_eq!(
            client
                .announce("http://tracker.invalid", &request, &|| true)
                .err(),
            Some(TrackerError::Busy)
        );
        assert_eq!(client.active.load(Ordering::Relaxed), 0);
    }
}

#[test]
fn privileged_and_proxy_listener_claims_fail_before_resolution() {
    let direct = Client::new(MAX_TIMEOUT).expect("client");
    let proxy = ProxyEndpoint::new(1080).expect("proxy");
    let proxied = Client::new(MAX_TIMEOUT).expect("client").with_proxy(proxy);
    for (protocol, url) in [
        (Http, "http://tracker.invalid"),
        (TrackerProtocol::Https, "https://tracker.invalid"),
        (Udp, "udp://tracker.invalid:6881"),
    ] {
        let mut request = sample(protocol);
        for port in [1, 1023] {
            request.port = std::num::NonZeroU16::new(port);
            assert_eq!(
                direct.announce(url, &request, &|| true).err(),
                Some(TrackerError::Forbidden)
            );
        }
        request.proxy = Some(proxy);
        request.port = std::num::NonZeroU16::new(1024);
        assert_eq!(
            proxied.announce(url, &request, &|| true).err(),
            Some(TrackerError::Forbidden)
        );
    }
}

#[test]
fn a_proxy_bound_request_cannot_reach_an_unconfigured_transport_or_its_cache() {
    let mut input = sample(Http);
    input.proxy = ito_ports::network::ProxyEndpoint::new(1080);
    let client = Client::new(Duration::from_secs(2)).expect("direct client");
    assert_eq!(
        client
            .announce("http://tracker.invalid/", &input, &|| true)
            .err(),
        Some(TrackerError::Forbidden)
    );
}

impl Resolver for Answers {
    fn lookup(&self, host: &str, answers: &mut [Ipv4Addr; MAX_DNS_ANSWERS]) -> Result<usize> {
        assert_eq!(host, "tracker.invalid");
        for (dst, source) in answers.iter_mut().zip(&self.0) {
            *dst = *source;
        }
        Ok(self.0.len())
    }
}

#[test]
fn a_single_non_global_answer_blocks_the_whole_origin_before_any_socket_is_opened() {
    let global = Ipv4Addr::new(8, 8, 8, 8);
    let origin = Endpoint::parse("http://tracker.invalid/passkey?token=xyz", Http).expect("origin");
    assert_eq!(origin.resolve(None), Err(TrackerError::Unavailable));
    for ip in [
        Ipv4Addr::UNSPECIFIED,
        Ipv4Addr::LOCALHOST,
        Ipv4Addr::BROADCAST,
        Ipv4Addr::new(192, 0, 2, 1),
        Ipv4Addr::new(172, 16, 1, 1),
        Ipv4Addr::new(169, 254, 169, 254),
        Ipv4Addr::new(100, 64, 0, 1),
        Ipv4Addr::new(224, 1, 2, 3),
    ] {
        for answers in [vec![ip, global], vec![global, ip]] {
            assert_eq!(
                origin.resolve(Some(&Answers(answers))),
                Err(TrackerError::Forbidden)
            );
        }
        let url = format!("udp://{ip}:1024/announce");
        let literal = Endpoint::parse(&url, Udp).expect("numeric origin");
        assert_eq!(literal.resolve(None), Err(TrackerError::Forbidden));
    }
    let complete = Answers(vec![global; MAX_DNS_ANSWERS]);
    let selected = origin
        .resolve(Some(&complete))
        .expect("complete answer")
        .expect("address");
    assert_eq!(selected, SocketAddrV4::new(global, 80));
    assert_eq!(verify_peer(selected, selected.into()), Ok(()));
    for actual in [
        "8.8.8.8:81",
        "1.1.1.1:80",
        "127.0.0.1:80",
        "[::ffff:8.8.8.8]:80",
    ] {
        assert_eq!(
            verify_peer(selected, actual.parse::<SocketAddr>().expect("socket")),
            Err(TrackerError::Forbidden)
        );
    }
    assert_eq!(origin.resolve(Some(&Answers(vec![]))), Ok(None));
    let oversized = Answers(vec![global; MAX_DNS_ANSWERS + 1]);
    assert_eq!(origin.resolve(Some(&oversized)), Err(TrackerError::Limit));
}

#[test]
fn origin_and_protocol_checks_cannot_be_skipped_by_decrypted_input() {
    for (protocol, endpoint) in [
        (Http, "https://tracker.invalid"),
        (Udp, "http://tracker.invalid:1234"),
        (Http, "udp://tracker.invalid:1234"),
        (Http, "http://[::ffff:8.8.8.8]:80"),
        (Http, "http://tracker.invalid:443"),
        (Udp, "udp://tracker.invalid:80"),
        (Udp, "udp://tracker.invalid:1023"),
        (Http, "http://user@tracker.invalid/"),
        (Http, "http://tracker.invalid/\r\nX-Header:secret"),
        (
            Http,
            "http://tracker.invalid/announce?token=x&INFO_HASH=other",
        ),
        (Udp, "udp://tracker.invalid:2048/announce?%70ort=8"),
        (Http, "http://tracker.invalid/announce?PoRt=65535"),
        (
            TrackerProtocol::Https,
            "https://tracker.invalid/announce?x=y&port=6881",
        ),
        (Http, "http://tracker.invalid/announce?passkey=x;peer_id=y"),
        (Http, "http://0x7f000001/"),
        (Http, "http://127.1/"),
        (Udp, "udp://tracker.invalid"),
        (Http, "http://tracker.invalid/path#fragment"),
    ] {
        assert!(Endpoint::parse(endpoint, protocol).is_err());
    }
    let valid = Endpoint::parse("UDP://8.8.8.8:1024/announce", Udp).expect("port boundary");
    assert_eq!(
        valid
            .resolve(None)
            .expect("numeric")
            .expect("address")
            .port(),
        1024
    );
}

#[test]
fn withdrawal_is_sticky_and_precedes_resolution_and_delivery() {
    let timeout = Duration::from_secs(1);
    let valid = Cell::new(false);
    let permission = || valid.get();
    let deadline = Deadline::new(timeout, &permission).expect("clock");
    assert_eq!(deadline.remaining(), Err(TrackerError::Cancelled));
    valid.set(true);
    assert_eq!(deadline.remaining(), Err(TrackerError::Cancelled));
    let expired = Deadline::new(Duration::ZERO, &permission).expect("deadline");
    assert_eq!(expired.remaining(), Err(TrackerError::Timeout));
    let client = Client::new(timeout).expect("client");
    let target = "http://tracker.invalid/synthetic-key";
    let request = sample(Http);
    assert_eq!(
        client.announce(target, &request, &|| false).err(),
        Some(TrackerError::Cancelled)
    );
    assert_eq!(
        client.announce(target, &request, &|| true).err(),
        Some(TrackerError::Unavailable)
    );
    assert_eq!(client.active.load(Ordering::Relaxed), 0);
}

#[test]
fn empty_or_oversized_requests_and_exhausted_call_slots_never_start_discovery() {
    assert_eq!(
        Client::new(Duration::ZERO).err(),
        Some(TrackerError::Invalid)
    );
    assert_eq!(
        Client::new(Duration::from_secs(46)).err(),
        Some(TrackerError::Limit)
    );
    let client = Client::new(MAX_TIMEOUT).expect("upper limit");
    let send = |request: &Announce| {
        client
            .announce("http://tracker.invalid", request, &|| true)
            .err()
    };
    let mut request = sample(Http);
    request.num_want = 0;
    assert_eq!(send(&request), Some(TrackerError::Invalid));
    request.num_want = MAX_TRACKER_PEERS as u16 + 1;
    assert_eq!(send(&request), Some(TrackerError::Limit));
    request.num_want -= 1;
    assert_eq!(send(&request), Some(TrackerError::Unavailable));
    request.peer_id = [0; 20];
    assert_eq!(send(&request), Some(TrackerError::Invalid));
    let mut request = sample(Udp);
    request.info_hash = [0; 20];
    assert_eq!(send(&request), Some(TrackerError::Invalid));
    let slots: Vec<_> = (0..MAX_CALLS)
        .map(|_| Slot::acquire(&client.active).expect("slot"))
        .collect();
    assert_eq!(
        Slot::acquire(&client.active).err(),
        Some(TrackerError::Busy)
    );
    drop(slots);
    assert_eq!(client.active.load(Ordering::Relaxed), 0);
}

#[test]
fn an_ipv6_hint_cannot_widen_an_ipv4_only_proxy_or_udp_tracker() {
    let direct = Client::new(MAX_TIMEOUT).expect("client");
    let proxy = ProxyEndpoint::new(1080).expect("proxy");
    let proxied = Client::new(MAX_TIMEOUT).expect("client").with_proxy(proxy);
    for (protocol, url) in [
        (Http, "http://tracker.invalid"),
        (TrackerProtocol::Https, "https://tracker.invalid"),
        (Udp, "udp://tracker.invalid:6881"),
    ] {
        let mut request = sample(protocol);
        request.families = PeerFamilies::Dual;
        if protocol == Udp {
            assert_eq!(
                direct.announce(url, &request, &|| true).err(),
                Some(TrackerError::Forbidden)
            );
        }
        request.proxy = Some(proxy);
        assert_eq!(
            proxied.announce(url, &request, &|| true).err(),
            Some(TrackerError::Forbidden)
        );
    }
}

#[cfg(not(target_os = "android"))]
#[test]
fn only_a_complete_empty_dns_answer_counts_as_a_private_site_failure() {
    use TrackerError::{RouteUnavailable, Unavailable};
    use ito_domain::SourcePrivacy::{Private, Public};

    struct Miss;

    impl Resolver for Miss {
        fn lookup(&self, _: &str, _: &mut [Ipv4Addr; MAX_DNS_ANSWERS]) -> Result<usize> {
            Err(Unavailable)
        }
    }

    let check = |client: &Client, private, public| {
        for (privacy, error) in [(Private, private), (Public, public)] {
            let mut request = sample(TrackerProtocol::Https);
            request.privacy = privacy;
            let result = client.announce("https://tracker.invalid/", &request, &|| true);
            assert_eq!(result.err(), Some(error), "{privacy:?}");
            assert_eq!(client.active.load(Ordering::Relaxed), 0);
        }
    };
    let client = Client::new(MAX_TIMEOUT)
        .expect("client")
        .with_platform_tls()
        .expect("TLS");
    check(&client, RouteUnavailable, Unavailable);
    let client = client.with_resolver(Arc::new(Miss));
    check(&client, RouteUnavailable, Unavailable);
    let client = client.with_resolver(Arc::new(Answers(Vec::new())));
    check(&client, Unavailable, Unavailable);
}

#[cfg(not(target_os = "android"))]
#[test]
fn a_stopped_local_proxy_is_not_evidence_against_the_private_site() {
    let local = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("reserve port");
    let proxy = ProxyEndpoint::new(local.local_addr().expect("address").port()).expect("proxy");
    let mut request = sample(TrackerProtocol::Https);
    request.privacy = ito_domain::SourcePrivacy::Private;
    request.proxy = Some(proxy);
    let client = Client::new(Duration::from_secs(3))
        .expect("client")
        .with_platform_tls()
        .expect("TLS")
        .with_proxy(proxy);
    drop(local);
    let result = client.announce("https://11.0.0.1/", &request, &|| true);
    assert_eq!(result.err(), Some(TrackerError::RouteUnavailable));
}

#[test]
fn a_network_outage_is_not_evidence_against_the_private_site() {
    for kind in [
        std::io::ErrorKind::NetworkDown,
        std::io::ErrorKind::NetworkUnreachable,
    ] {
        assert_eq!(
            deadline::failure(kind.into()),
            TrackerError::RouteUnavailable
        );
    }
}
