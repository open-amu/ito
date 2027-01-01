//! A corrupt native receipt can never imply an installed source grant.

use super::*;

#[test]
fn outbound_ipv6_requires_direct_tcp_and_an_independent_source_for_each_peer() {
    const IPV6: u32 = 128;
    let open = || Route {
        transport: Actual::open_for_test(4),
        protocols: IPV6,
        ..Route::default()
    };
    let bare = open().decode().expect("IPv6 without a listener");
    assert!(bare.policy.outbound_ipv6 && bare.policy.listener.is_none());
    let granted = || Route {
        protocols: IPV6 | 1 | 16,
        candidates: 2,
        http: 1,
        pex: 1,
        counts: TransferCounts {
            ipv6: 2,
            ..TransferCounts::default()
        },
        ..open()
    };
    let observed = granted().decode().expect("HTTP and PEX route");
    assert!(observed.policy.outbound_ipv6 && observed.counts.ipv6 == 2);
    let mut udp = granted();
    udp.protocols = IPV6 | 2 | 16;
    udp.http = 0;
    udp.udp = 1;
    assert!(
        udp.decode().is_err(),
        "IPv4-only UDP tracker credited with IPv6"
    );
    for invalid in [
        Route {
            protocols: IPV6,
            ..Route::default()
        },
        Route {
            candidates: 1,
            ..open()
        },
        Route {
            protocols: IPV6 | 256,
            ..open()
        },
        Route {
            protocols: IPV6 | 1,
            proxy_port: 1080,
            ..open()
        },
        Route {
            protocols: IPV6 | 64 | 32,
            ..listening()
        },
        Route {
            protocols: 1 | 16,
            ..granted()
        },
    ] {
        assert!(invalid.decode().is_err());
    }
    let changes: [fn(&mut TransferCounts); 5] = [
        |c| c.inbound = 1,
        |c| c.utp_out = 1,
        |c| c.ipv6 = 3,
        |c| c.local = 1,
        |c| c.multicast = 1,
    ];
    for change in changes {
        let mut raw = granted();
        change(&mut raw.counts);
        assert!(raw.decode().is_err());
    }
}

#[test]
fn a_roster_can_hold_more_than_one_full_batch() {
    assert_eq!(MAX_BATCH, 128);
    for candidates in [128, 129, 199, 200, 201] {
        let route = Route {
            protocols: 1,
            candidates,
            http: 4,
            transport: Actual::open_for_test(4),
            ..Route::default()
        };
        assert_eq!(route.decode().is_ok(), candidates <= 200, "{candidates}");
    }
    for connections in [199, 200, 201] {
        let route = Route {
            protocols: 1 | 8 | 16,
            candidates: 200,
            http: 128,
            dht: 36,
            pex: 36,
            transport: Actual::open_for_test(connections),
            ..Route::default()
        };
        assert_eq!(route.decode().is_ok(), connections == 200, "{connections}");
    }
}

#[test]
fn only_connections_backed_by_a_protocol_and_bounded_roster_count() {
    for protocols in [0, 1, 2, 3, 4, 7, 8, 16, 31, 32, u32::MAX] {
        for candidates in [0, 1, 4, 128, 129, 200, 201, u32::MAX] {
            for (http, udp) in [(0, 0), (1, 0), (0, 1), (2, 2), (3, 2), (u32::MAX, 1)] {
                let mut route = Route {
                    protocols,
                    candidates,
                    http,
                    udp,
                    ..Route::default()
                };
                if protocols != 0 {
                    route.transport = Actual::open_for_test(4);
                }
                let valid = protocols <= 31
                    && candidates <= 200
                    && (protocols != 0 || candidates == 0)
                    && (http == 0 || protocols & 1 != 0)
                    && (udp == 0 || protocols & 2 != 0)
                    && u64::from(http) + u64::from(udp) <= u64::from(candidates.min(4));
                assert_eq!(route.decode().is_ok(), valid);
            }
        }
    }
    assert!(
        Route {
            protocols: 1,
            ..Route::default()
        }
        .decode()
        .is_err()
    );
}

fn listening() -> Route {
    Route {
        transport: Actual::open_for_test(4),
        protocols: 64 | 32,
        listener: Listener::encode(crate::ListenerPolicy {
            endpoint: "192.168.253.1:1024".parse().expect("address"),
            interface: core::num::NonZeroU32::MIN,
            prefix: Some(24),
            additional_ipv6: Some("2001:4860::1".parse().expect("address")),
            utp: true,
            outbound_tcp: true,
        })
        .expect("listener"),
        candidates: 1,
        counts: TransferCounts {
            inbound: 3,
            utp_in: 1,
            utp_out: 1,
            ipv6: 2,
            local: 2,
            multicast: 1,
        },
        ..Route::default()
    }
}

#[test]
fn the_handshake_counts_toward_every_limit_before_it_names_a_torrent() {
    assert!(listening().decode().is_ok());
    let changes: [fn(&mut Route); 14] = [
        |r| r.counts.inbound += 1,
        |r| r.counts.inbound = u32::MAX,
        |r| r.counts.ipv6 += 1,
        |r| r.counts.local += 1,
        |r| r.counts.utp_in = 4,
        |r| r.counts.utp_out = 2,
        |r| r.counts.multicast = 2,
        |r| r.protocols = 64,
        |r| r.proxy_port = 1080,
        |r| r.listener = Listener::default(),
        |r| r.candidates = 0,
        |r| r.protocols = 32,
        |r| r.protocols = 128,
        |r| r.protocols = 0,
    ];
    for (case, change) in changes.into_iter().enumerate() {
        let mut raw = listening();
        change(&mut raw);
        assert!(raw.decode().is_err(), "invalid connection proof {case}");
    }
}

#[test]
fn a_single_ipv6_listener_rejects_extra_sockets_and_ipv4_counts() {
    let mut raw = listening();
    raw.listener = Listener::encode(crate::ListenerPolicy {
        endpoint: "[2001:4860:1::1]:6881".parse().expect("IPv6"),
        interface: core::num::NonZeroU32::MIN,
        prefix: None,
        additional_ipv6: None,
        utp: false,
        outbound_tcp: true,
    })
    .expect("single family");
    raw.protocols = 64;
    raw.counts = TransferCounts {
        inbound: 1,
        ipv6: 1,
        ..TransferCounts::default()
    };
    let grant = raw
        .listener
        .decode(raw.protocols)
        .expect("valid")
        .expect("present");
    assert!(grant.endpoint.is_ipv6());
    assert_eq!(
        grant.ipv6().map(core::net::IpAddr::from),
        Some(grant.endpoint.ip())
    );
    assert!(raw.validate_counts(
        TrackerPolicy {
            listener: Some(grant),
            ..TrackerPolicy::default()
        },
        0,
        4
    ));
    raw.counts.ipv6 = 0;
    assert!(!raw.validate_counts(
        TrackerPolicy {
            listener: Some(grant),
            ..TrackerPolicy::default()
        },
        0,
        4
    ));
    for extra in [
        crate::ListenerPolicy {
            prefix: Some(24),
            ..grant
        },
        crate::ListenerPolicy {
            additional_ipv6: grant.ipv6(),
            ..grant
        },
        crate::ListenerPolicy {
            endpoint: "[::]:6881".parse().expect("wildcard"),
            ..grant
        },
    ] {
        assert!(Listener::encode(extra).is_err());
    }
}
